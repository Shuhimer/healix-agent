//! First-run setup.
use crate::cli::Init;
use crate::connect::{App, Exit, exit};
use anyhow::{Result, bail};
use healix_core::{Config, Lang, brand, secret};
use serde_json::json;
use std::io::Write;
use toml_edit::{DocumentMut, Item, Table, value};

struct Preset {
    name: &'static str,
    kind: &'static str,
    url: &'static str,
    key: &'static str,
    model: &'static str,
    window: i64,
}
const PRESETS: &[Preset] = &[
    Preset {
        name: "deepseek",
        kind: "openai",
        url: "https://api.deepseek.com/v1",
        key: "env:DEEPSEEK_API_KEY",
        model: "deepseek-chat",
        window: 128_000,
    },
    Preset { name: "vllm", kind: "openai", url: "http://localhost:8000/v1", key: "", model: "", window: 32_768 },
    Preset {
        name: "openai",
        kind: "openai",
        url: "https://api.openai.com/v1",
        key: "env:OPENAI_API_KEY",
        model: "",
        window: 128_000,
    },
    Preset {
        name: "anthropic",
        kind: "anthropic",
        url: "https://api.anthropic.com",
        key: "env:ANTHROPIC_API_KEY",
        model: "",
        window: 200_000,
    },
    Preset { name: "custom", kind: "openai", url: "", key: "", model: "", window: 128_000 },
];

fn ask(q: &str, default: &str) -> Result<String> {
    print!("{q}{} ", if default.is_empty() { ":".into() } else { format!(" [{default}]:") });
    std::io::stdout().flush()?;
    let mut s = String::new();
    if std::io::stdin().read_line(&mut s)? == 0 {
        bail!(Exit(exit::INTERRUPTED, "cancelled; nothing was written".into()));
    }
    let s = s.trim();
    Ok(if s.is_empty() { default.into() } else { s.into() })
}

pub fn run(app: &App, mut o: Init) -> Result<i32> {
    let file = app.paths.config_file();
    if file.exists() && !o.force {
        bail!(Exit(
            exit::USAGE,
            format!(
                "{} already exists; change it with `{} config set`, or replace it with --force",
                file.display(),
                brand::BIN_NAME
            )
        ));
    }
    let interactive = !o.yes && App::interactive();
    if !interactive && !o.yes && o.provider.is_none() {
        bail!(Exit(
            exit::USAGE,
            "nobody can answer questions here; use --yes with --provider and the other options".into()
        ));
    }
    let mut lang = Lang::resolve(o.language.as_deref().unwrap_or("auto"), "en");
    if interactive {
        if o.language.is_none() {
            o.language = Some(ask("Language / 언어 (en, ko)", lang.code())?);
            lang = Lang::resolve(o.language.as_deref().unwrap_or("en"), "en");
        }
        if o.provider.is_none() {
            println!("{}", lang.t("init.providers"));
            o.provider = Some(ask(&lang.t("init.provider"), "deepseek")?);
        }
    }
    let language = o.language.clone().unwrap_or_else(|| "en".into());
    if Lang::parse(&language).is_none() {
        bail!(Exit(exit::USAGE, format!("language must be en or ko, not {language:?}")));
    }
    let provider = o.provider.clone().unwrap_or_else(|| "none".into()).to_lowercase();
    let mut doc: DocumentMut = lang.t("init.header").parse()?;
    doc["version"] = value(healix_core::config::CONFIG_VERSION);
    doc["language"] = Item::Table(Table::new());
    doc["language"]["interface"] = value(lang.code());
    if provider != "none" {
        let Some(p) = PRESETS.iter().find(|p| p.name == provider) else {
            let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
            bail!(Exit(exit::USAGE, format!("unknown provider {provider:?}; use {} or none", names.join(", "))));
        };
        let mut url = o.base_url.clone().unwrap_or_else(|| p.url.into());
        let mut model = o.model.clone().unwrap_or_else(|| p.model.into());
        let mut key = o.api_key.clone().unwrap_or_else(|| p.key.into());
        if interactive {
            if o.base_url.is_none() {
                url = ask(&lang.t("init.url"), &url)?;
            }
            if o.model.is_none() {
                model = ask(&lang.t("init.model"), &model)?;
            }
            if o.api_key.is_none() {
                println!("{}", lang.t("init.key_help"));
                key = ask(&lang.t("init.key"), &key)?;
            }
        }
        if model.is_empty() {
            bail!(Exit(exit::USAGE, format!("say which model of {provider} to use with --model")));
        }
        if !key.is_empty() {
            secret::validate(&key).map_err(|e| Exit(exit::USAGE, e.to_string()))?;
        }
        let mut t = Table::new();
        t["kind"] = value(p.kind);
        t["base_url"] = value(url);
        if !key.is_empty() {
            t["api_key"] = value(&key);
        }
        t["models"] = value(toml_edit::Array::from_iter([model.as_str()]));
        t["context_window"] = value(p.window);
        doc["model"] = Item::Table(Table::new());
        doc["model"]["provider"] = value(p.name);
        doc["model"]["name"] = value(model);
        let mut all = Table::new();
        all.set_implicit(true);
        all[p.name] = Item::Table(t);
        doc["providers"] = Item::Table(all);
    }
    let policy = match o.policy {
        Some(p) => p.replace('-', "_"),
        None if interactive => {
            println!("{}", lang.t("init.policy_help"));
            ask(&lang.t("init.policy"), "interactive")?
        }
        None => "interactive".into(),
    };
    doc["policy"] = Item::Table(Table::new());
    doc["policy"]["profile"] = value(policy);
    let text = doc.to_string();
    let c = Config::parse(&text, &file).map_err(|e| Exit(exit::USAGE, e.to_string()))?;
    if let Some(p) = c.validate().first() {
        bail!(Exit(exit::USAGE, p.clone()));
    }
    app.paths.ensure()?;
    if file.exists() {
        let kept = file.with_extension(format!("{}.toml", healix_core::now().replace([':', '.'], "-")));
        std::fs::copy(&file, &kept)?;
        println!("{}", kept.display());
    }
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    healix_core::paths::write_private(&file, text.as_bytes())?;
    app.db()?;
    let missing = c
        .providers
        .values()
        .filter_map(|p| p.api_key.as_deref())
        .find_map(|k| secret::resolve(k).err())
        .map(|e| e.to_string());
    let mut t = lang.tf("init.done", &[("path", &file.display().to_string()), ("program", brand::BIN_NAME)]);
    if let Some(m) = &missing {
        t.push_str(&format!("\n{}", crate::view::yellow(&lang.tf("init.missing_key", &[("problem", m)]))));
    }
    app.say(&json!({"path": file, "credential_problem": missing}), &t);
    Ok(0)
}
