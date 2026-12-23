//! First-run setup.
use crate::cli::Init;
use crate::connect::{App, Exit, exit};
use crate::import;
use crate::view::{clean, dim};
use anyhow::{Result, bail};
use healix_core::foreign::{self, Found, Left};
use healix_core::redact::redact;
use healix_core::{Lang, brand, secret, settings};
use serde_json::json;
use std::io::Write;

struct Preset {
    name: &'static str,
    kind: &'static str,
    url: &'static str,
    key: &'static str,
    window: u32,
    output: u32,
}
const PRESETS: &[Preset] = &[
    Preset { name: "openai-compatible", kind: "openai_compatible", url: "", key: "", window: 128_000, output: 8192 },
    Preset {
        name: "openai",
        kind: "openai",
        url: "https://api.openai.com/v1",
        key: "env:OPENAI_API_KEY",
        window: 128_000,
        output: 32_000,
    },
    Preset {
        name: "claude",
        kind: "anthropic",
        url: "https://api.anthropic.com",
        key: "env:ANTHROPIC_API_KEY",
        window: 200_000,
        output: 64_000,
    },
];

fn known(name: &str) -> bool {
    name == "none" || PRESETS.iter().any(|p| p.name == name)
}

pub fn ask(q: &str, default: &str) -> Result<String> {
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
    if !interactive && !o.yes && o.provider.is_none() && o.import.is_empty() {
        bail!(Exit(
            exit::USAGE,
            "nobody can answer questions here; use --yes with --provider and the other options".into()
        ));
    }
    let mut found =
        if o.no_import || o.provider.is_some() && o.import.is_empty() { vec![] } else { crate::import::discover() };
    if !o.import.is_empty() {
        found = crate::import::named(found, &o.import)?;
    } else if !interactive {
        found.clear();
    }
    let mut lang = Lang::resolve(o.language.as_deref().unwrap_or("auto"), "en");
    if interactive {
        if o.language.is_none() {
            o.language = Some(ask("Language / 언어 (en, ko)", lang.code())?);
            lang = Lang::resolve(o.language.as_deref().unwrap_or("en"), "en");
        }
        if o.import.is_empty() && !found.is_empty() {
            found = crate::import::choose(&lang, found)?.unwrap_or_default();
        }
        if o.provider.is_none() && !found.iter().any(|f| !f.providers.is_empty()) {
            println!("{}", lang.t("init.providers"));
            // No service is preferred over another, so there is no default.
            while !o.provider.as_deref().is_some_and(known) {
                o.provider = Some(ask(&lang.t("init.provider"), "")?.to_lowercase());
            }
        }
    }
    let language = o.language.clone().unwrap_or_else(|| "en".into());
    if Lang::parse(&language).is_none() {
        bail!(Exit(exit::USAGE, format!("language must be en or ko, not {language:?}")));
    }
    let provider = o.provider.clone().unwrap_or_else(|| "none".into()).to_lowercase();
    let mut doc = json!({});
    let mut own = json!({"version": healix_core::config::CONFIG_VERSION, "language": {"interface": lang.code()}});
    if provider != "none" {
        let Some(p) = PRESETS.iter().find(|p| p.name == provider) else {
            let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
            bail!(Exit(exit::USAGE, format!("unknown provider {provider:?}; use {} or none", names.join(", "))));
        };
        let mut url = o.base_url.clone().unwrap_or_else(|| p.url.into());
        let mut model = o.model.clone().unwrap_or_default();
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
        if url.is_empty() {
            bail!(Exit(
                exit::USAGE,
                format!("say where {provider} is with --base-url, such as http://localhost:8000/v1")
            ));
        }
        if model.is_empty() {
            bail!(Exit(exit::USAGE, format!("say which model of {provider} to use with --model")));
        }
        if !key.is_empty() {
            secret::validate(&key).map_err(|e| Exit(exit::USAGE, e.to_string()))?;
        }
        let mut t = json!({"kind": p.kind, "base_url": url});
        if !key.is_empty() {
            t["api_key"] = json!(key);
        }
        t["models"] = json!([model]);
        t["context_window"] = json!(p.window);
        t["max_output_tokens"] = json!(p.output);
        doc["model"] = json!(format!("{}/{model}", p.name));
        own["providers"] = json!({ p.name: t });
    }
    doc[settings::OWN] = own;
    let mut left: Vec<Left> = found.iter().flat_map(|f| f.left.clone()).collect();
    if !found.is_empty() {
        let more = import::loose(&found);
        if !app.global.json {
            print!("{}{}", import::preview(&lang, &found), dim(&import::left_text(&lang, &left)));
        }
        let mut allow = false;
        if interactive && !more.is_empty() {
            println!("{}\n  {}", lang.t("import.loose"), clean(&redact(&more.join("\n  "))));
            allow = import::yes(&lang, "import.ask_loose", false)?;
        }
        let refs: Vec<&Found> = found.iter().collect();
        left.extend(foreign::apply(&mut doc, &refs, allow));
        if interactive {
            import::choose_model(&lang, &mut doc)?;
        }
        let first = doc[settings::OWN]["providers"].as_object().and_then(|p| p.keys().next().cloned());
        if let (true, Some(p)) = (doc["model"].is_null(), first) {
            // Without one the program could not start a conversation.
            let m = match (&o.model, interactive) {
                (Some(m), _) => m.clone(),
                (None, true) => ask(&lang.tf("import.which", &[("provider", &p)]), "")?,
                _ => String::new(),
            };
            if !m.is_empty() {
                doc["model"] = json!(if m.starts_with(&format!("{p}/")) { m } else { format!("{p}/{m}") });
            }
        }
        if interactive && !import::yes(&lang, "import.ask", true)? {
            bail!(Exit(exit::INTERRUPTED, lang.t("import.nothing")));
        }
    }
    let own = &mut doc[settings::OWN].take();
    let policy = match o.policy {
        Some(p) => p.replace('-', "_"),
        // The rules that were taken over say more.
        None if interactive && found.is_empty() => {
            println!("{}", lang.t("init.policy_help"));
            ask(&lang.t("init.policy"), "interactive")?
        }
        None => "interactive".into(),
    };
    match policy.as_str() {
        "interactive" if !doc["permissions"]["defaultMode"].is_null() => {}
        "interactive" => doc["permissions"]["defaultMode"] = json!("default"),
        "read_only" => doc["permissions"]["defaultMode"] = json!("plan"),
        "autonomous" => doc["permissions"]["defaultMode"] = json!("auto"),
        // Claude Code has nothing like it.
        p => own["policy"] = json!({"profile": p}),
    }
    doc[settings::OWN] = own.take();
    let text = serde_json::to_string_pretty(&doc)? + "\n";
    let c = settings::parse(&text, &file).map_err(|e| Exit(exit::USAGE, e.to_string()))?;
    if let Some(p) = c.validate().first() {
        bail!(Exit(exit::USAGE, p.clone()));
    }
    app.paths.ensure()?;
    if file.exists() {
        println!("{}", crate::local::keep(&file)?.display());
    }
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    healix_core::paths::write_private(&file, text.as_bytes())?;
    app.db()?;
    let after = import::copy(app, &found);
    let missing = if found.is_empty() {
        let mut keys = c.providers.values().filter_map(|p| p.api_key.as_deref());
        keys.find_map(|k| secret::resolve(k).err()).map(|e| e.to_string())
    } else {
        Some(import::missing(&doc).join("; ")).filter(|m| !m.is_empty())
    };
    let mut t = lang.tf("init.done", &[("path", &file.display().to_string()), ("program", brand::BIN_NAME)]);
    if let Some(m) = &missing {
        t.push_str(&format!("\n{}", crate::view::yellow(&lang.tf("init.missing_key", &[("problem", m)]))));
    }
    if !after.is_empty() {
        t.push_str(&format!("\n{}", import::left_text(&lang, &after).trim_end()));
    }
    left.extend(after);
    let from: Vec<&str> = found.iter().map(|f| f.id).collect();
    let v =
        json!({"path": file, "credential_problem": missing, "imported": from, "left_out": import::left_json(&left)});
    app.say(&v, &t);
    Ok(0)
}
