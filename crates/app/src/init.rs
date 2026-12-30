//! First-run setup.
use crate::chat::transcript::warn;
use crate::cli::Init;
use crate::connect::{App, Exit, exit};
use crate::import;
use crate::pick::{Item, Picked, input, pick, wait};
use crate::view::{clean, dim, yellow};
use anyhow::{Result, bail};
use healix_core::config::ProviderConfig;
use healix_core::foreign::{self, Found, Left};
use healix_core::redact::redact;
use healix_core::{Lang, brand, secret, settings};
use serde_json::{Value, json};

struct Preset {
    name: &'static str,
    /// For people.
    title: &'static str,
    kind: &'static str,
    url: &'static str,
    /// Variable where the key usually is.
    var: &'static str,
    window: u32,
    output: u32,
}
const fn compatible(name: &'static str, title: &'static str, url: &'static str, var: &'static str) -> Preset {
    Preset { name, title, kind: "openai_compatible", url, var, window: 128_000, output: 8192 }
}
/// The first three are kinds of services, the rest well-known addresses.
const PRESETS: &[Preset] = &[
    Preset {
        name: "claude",
        title: "Claude",
        kind: "anthropic",
        url: "https://api.anthropic.com",
        var: "ANTHROPIC_API_KEY",
        window: 200_000,
        output: 64_000,
    },
    Preset {
        name: "openai",
        title: "OpenAI",
        kind: "openai",
        url: "https://api.openai.com/v1",
        var: "OPENAI_API_KEY",
        window: 128_000,
        output: 32_000,
    },
    compatible("openai-compatible", "Another address", "", ""),
    compatible("ollama", "Ollama", "http://localhost:11434/v1", ""),
    compatible("lmstudio", "LM Studio", "http://localhost:1234/v1", ""),
    compatible("vllm", "vLLM", "http://localhost:8000/v1", ""),
    compatible("openrouter", "OpenRouter", "https://openrouter.ai/api/v1", "OPENROUTER_API_KEY"),
    compatible("deepseek", "DeepSeek", "https://api.deepseek.com/v1", "DEEPSEEK_API_KEY"),
    compatible("groq", "Groq", "https://api.groq.com/openai/v1", "GROQ_API_KEY"),
    compatible("mistral", "Mistral", "https://api.mistral.ai/v1", "MISTRAL_API_KEY"),
    compatible("xai", "xAI", "https://api.x.ai/v1", "XAI_API_KEY"),
];

/// A provider as it goes into the settings, and the model to start with.
struct Chosen {
    name: String,
    provider: Value,
    model: String,
}

fn set(var: &str) -> bool {
    !var.is_empty() && std::env::var(var).is_ok_and(|v| !v.trim().is_empty())
}

fn valid_address(s: &str) -> bool {
    (s.starts_with("http://") || s.starts_with("https://"))
        && !s.contains(['\\', '@', '?', '#'])
        && !s.contains(char::is_whitespace)
        && !s.split_once("://").is_some_and(|(_, rest)| rest.starts_with('/') || rest.contains("://"))
        && healix_core::config::plain_http_address(s)
}

fn hide_address(s: &str) -> bool {
    // A password can be typed before the @. Hide a non-port value
    // immediately, even while the authority is incomplete.
    s.contains(['@', '?', '#'])
        || s.split_once("://")
            .is_some_and(|(_, rest)| rest.split('/').next().is_some_and(|host| host.contains(':') && !valid_address(s)))
}

/// Let the person choose everything from lists. Escape goes back one step,
/// and at the first one out of here.
async fn choose(lang: &Lang, o: &Init) -> Result<Option<Chosen>> {
    let t = |k: &str| lang.t(k);
    loop {
        let mut items: Vec<Item> = PRESETS[..2].iter().map(|p| Item::new(lang.word("said", p.title), p.url)).collect();
        items.push(Item::new(t("init.compatible"), t("init.compatible_detail")));
        let Picked::These(i) = wait(|| pick("", &t("init.provider"), &t("init.keys"), &mut items, 0, false))? else {
            return Ok(None);
        };
        let mut preset = &PRESETS[i[0]];
        let mut url = o.base_url.clone().unwrap_or_else(|| preset.url.into());
        if url.is_empty() {
            // Those with an address first, the other one last.
            let all: Vec<&Preset> = PRESETS[3..].iter().chain([&PRESETS[2]]).collect();
            let mut items: Vec<Item> = all.iter().map(|p| Item::new(lang.word("said", p.title), p.url)).collect();
            let Picked::These(i) = wait(|| pick("", &t("init.where"), &t("init.keys"), &mut items, 0, false))? else {
                continue;
            };
            preset = all[i[0]];
            url = preset.url.into();
            if url.is_empty() {
                let hint = t("init.url_help");
                let Some(u) = wait(|| {
                    crate::pick::checked_input(&t("init.url"), &hint, "", hide_address, |s| {
                        (!valid_address(s)).then(|| t("init.invalid_url"))
                    })
                })?
                else {
                    continue;
                };
                url = u.trim_end_matches('/').into();
            }
        }
        let p = json!({"kind": preset.kind, "base_url": url,
            "context_window": preset.window, "max_output_tokens": preset.output});
        let title = if preset.url.is_empty() {
            p["base_url"].as_str().unwrap_or(preset.title).to_string()
        } else {
            lang.word("said", preset.title)
        };
        if let Some((provider, model)) = connect(lang, &title, p, preset.var, o).await? {
            return Ok(Some(Chosen { name: preset.name.into(), provider, model }));
        }
    }
}

/// Names of models that cannot hold a conversation.
fn other_use(m: &str) -> bool {
    let m = m.to_lowercase();
    ["embed", "whisper", "tts", "dall-e", "moderation", "transcribe", "realtime", "image", "rerank", "sora", "audio"]
        .iter()
        .any(|w| m.contains(w))
}

/// Ask for the key, get the models with it and let the person choose one.
/// Nothing after Escape.
async fn connect(lang: &Lang, title: &str, mut p: Value, var: &str, o: &Init) -> Result<Option<(Value, String)>> {
    let t = |k: &str| lang.t(k);
    let official = p["kind"] != "openai_compatible" || !var.is_empty();
    let mut known = o.api_key.clone().or_else(|| p["api_key"].as_str().map(String::from));
    // One that is there already is tried first.
    if known.as_deref().is_some_and(|k| secret::resolve_key(k).is_err()) {
        known = None;
    }
    // What the next list tells, as it covers what was printed.
    let mut problem = String::new();
    loop {
        if known.is_none() {
            let mut items = vec![];
            if set(var) {
                items.push(("env", Item::new(lang.tf("init.key_env", &[("name", var)]), "")));
            }
            if !official {
                items.push(("none", Item::new(t("init.key_none"), t("init.key_none_detail"))));
            }
            items.push(("paste", Item::new(t("init.key_paste"), t("init.key_paste_detail"))));
            let mut how = "paste";
            if items.len() > 1 {
                let (ids, mut items): (Vec<_>, Vec<_>) = items.into_iter().unzip();
                let title = lang.tf("init.key", &[("service", title)]);
                match wait(|| pick(&problem, &title, &t("init.keys"), &mut items, 0, false))? {
                    Picked::These(i) => how = ids[i[0]],
                    _ => return Ok(None),
                }
            }
            known = match how {
                "env" => Some(format!("env:{var}")),
                "none" => None,
                _ => {
                    let title = lang.tf("init.key", &[("service", title)]);
                    match wait(|| input(&title, &t("init.key_help"), "", true))? {
                        Some(k) => match secret::validate_key(&k) {
                            Ok(()) => Some(k),
                            Err(e) => {
                                problem = yellow(&e.to_string());
                                warn(&problem);
                                continue;
                            }
                        },
                        None => return Ok(None),
                    }
                }
            };
        }
        problem.clear();
        if let Some(fields) = p.as_object_mut() {
            fields.shift_remove("api_key");
        }
        if let Some(k) = &known {
            p["api_key"] = json!(k);
        }
        if let Some(m) = &o.model {
            p["models"] = json!([m]);
            return Ok(Some((p, m.clone())));
        }
        warn(dim(&lang.tf("init.asking", &[("service", title)])));
        let names = async {
            let cfg: ProviderConfig = serde_json::from_value(p.clone())?;
            let limit = std::time::Duration::from_secs(15);
            let c = healix_providers::create("setup", &cfg)?;
            let v = tokio::time::timeout(limit, c.models())
                .await
                .map_err(|_| anyhow::anyhow!(lang.t("init.no_answer")))??;
            anyhow::ensure!(!v.is_empty(), lang.t("init.names_none"));
            anyhow::Ok(v)
        }
        .await;
        let model = match names {
            Ok(v) => {
                let (other, mut v): (Vec<_>, Vec<_>) = v.into_iter().partition(|m| other_use(m));
                v.extend(other);
                let mut items: Vec<Item> = v.iter().map(|m| Item::new(crate::view::clean(m), "")).collect();
                match wait(|| pick("", &t("init.model"), &t("init.model_keys"), &mut items, 0, false))? {
                    Picked::These(i) => Some(v[i[0]].clone()),
                    Picked::More => wait(|| input(&t("init.model_name"), &t("init.back"), "", false))?,
                    Picked::Nothing => return Ok(None),
                }
            }
            Err(e) => {
                let e = clean(&redact(&format!("{e:#}")));
                problem = yellow(&lang.tf("init.no_models", &[("service", title), ("problem", &e)]));
                warn(&problem);
                let mut items = vec![Item::new(t("init.again"), ""), Item::new(t("init.model_name"), "")];
                match wait(|| pick(&problem, &t("init.what_now"), &t("init.keys"), &mut items, 0, false))? {
                    Picked::These(i) if i[0] == 1 => wait(|| input(&t("init.model_name"), &t("init.back"), "", false))?,
                    Picked::These(_) => None,
                    _ => return Ok(None),
                }
            }
        };
        match model {
            Some(m) => {
                p["models"] = json!([m]);
                return Ok(Some((p, m)));
            }
            None => known = None,
        }
    }
}

/// Add a service to the settings that are there. Returns the model to use.
pub async fn add(app: &App) -> Result<Option<String>> {
    let Some(mut c) = choose(&app.lang, &Init::default()).await? else { return Ok(None) };
    app.edit_config(|doc| {
        if doc[settings::OWN].is_null() {
            doc[settings::OWN] = json!({"version": healix_core::config::CONFIG_VERSION});
        }
        let all = &mut doc[settings::OWN]["providers"];
        if all.is_null() {
            *all = json!({});
        }
        let name = free_name(all, &c.name, &c.provider);
        if let Some(old) = all.get(&name).and_then(Value::as_object) {
            // The same service again: a new key or one more model.
            let mut new = old.clone();
            let mut models = old.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
            if !models.contains(&json!(c.model)) {
                models.push(json!(c.model));
            }
            new.insert("models".into(), json!(models));
            match c.provider.get("api_key") {
                Some(k) => new.insert("api_key".into(), k.clone()),
                None => new.shift_remove("api_key"),
            };
            c.provider = json!(new);
        }
        all[&name] = c.provider.clone();
        c.name = name;
        if doc["model"].is_null() && app.config.model.name.is_empty() {
            doc["model"] = json!(format!("{}/{}", c.name, c.model));
        }
        Ok(())
    })?;
    Ok(Some(format!("{}/{}", c.name, c.model)))
}

/// The name itself, unless it stands for a service somewhere else.
fn free_name(all: &Value, name: &str, new: &Value) -> String {
    let fits = |n: &String| all[n].is_null() || all[n]["base_url"] == new["base_url"] && all[n]["kind"] == new["kind"];
    std::iter::once(name.to_string())
        .chain((2..).map(|i| format!("{name}-{i}")))
        .find(fits)
        .unwrap_or_else(|| name.into())
}

/// On the first start without settings the person is led through them.
pub async fn first(app: App) -> Result<App> {
    let needed = App::interactive()
        && app.global.remote.is_none()
        && app.config.providers.is_empty()
        && !app.paths.config_file().exists();
    if !needed {
        return Ok(app);
    }
    run(&app, Init::default()).await?;
    App::load(app.global)
}

/// Settings of another agent may lack a key that can be used here, or a model.
/// Ask for what is missing for the provider to start with.
async fn usable(lang: &Lang, doc: &mut Value, o: &Init) -> Result<()> {
    let model = doc["model"].as_str().unwrap_or("").to_string();
    let all = &doc[settings::OWN]["providers"];
    let name = model.split_once('/').map(|m| m.0.to_string());
    let Some(name) = name.or_else(|| all.as_object()?.keys().next().cloned()) else { return Ok(()) };
    let p = all[&name].clone();
    let key = p["api_key"].as_str();
    let has_key = key.is_some_and(|k| secret::resolve_key(k).is_ok());
    let has_key = has_key || key.is_none() && p["kind"] == "openai_compatible" || !doc["apiKeyHelper"].is_null();
    if has_key && !model.is_empty() {
        return Ok(());
    }
    let var = key.and_then(secret::env_var).unwrap_or("").to_string();
    let chosen = Init { model: model.split_once('/').map(|m| m.1.to_string()), ..o.clone() };
    if let Some((mut new, model)) = connect(lang, &name, p.clone(), &var, &chosen).await? {
        // The other models stay registered.
        let mut models = p["models"].as_array().cloned().unwrap_or_default();
        if !models.contains(&json!(model)) {
            models.push(json!(model));
        }
        new["models"] = json!(models);
        doc["model"] = json!(format!("{name}/{model}"));
        doc[settings::OWN]["providers"][&name] = new;
    }
    Ok(())
}

pub async fn run(app: &App, o: Init) -> Result<i32> {
    let file = app.paths.config_file();
    if file.exists() && !o.force {
        bail!(Exit(
            exit::USAGE,
            app.lang.tf("err.config_exists", &[("file", &file.display().to_string()), ("program", brand::BIN_NAME)])
        ));
    }
    let interactive = !o.yes && App::interactive();
    if !interactive && !o.yes && o.provider.is_none() && o.import.is_empty() {
        bail!(Exit(exit::USAGE, app.lang.t("err.init_quiet")));
    }
    let mut found =
        if o.no_import || o.provider.is_some() && o.import.is_empty() { vec![] } else { crate::import::discover() };
    if !o.import.is_empty() {
        found = crate::import::named(found, &o.import)?;
    } else if !interactive {
        found.clear();
    }
    let language = o.language.clone().unwrap_or_else(|| "auto".into());
    if language != "auto" && Lang::parse(&language).is_none() {
        bail!(Exit(exit::USAGE, app.lang.tf("err.language", &[("value", &format!("{language:?}"))])));
    }
    let lang = Lang::resolve(&language, "en");
    if interactive && o.base_url.as_deref().is_some_and(|s| !valid_address(s)) {
        bail!(Exit(exit::USAGE, lang.t("init.invalid_url")));
    }
    if interactive && o.import.is_empty() && !found.is_empty() {
        found = wait(|| import::choose(&lang, found))?.unwrap_or_default();
    }
    let mut doc = json!({});
    let mut own = json!({"version": healix_core::config::CONFIG_VERSION});
    if o.language.is_some() {
        own["language"] = json!({"interface": lang.code()});
    }
    let mut add = |c: Chosen| {
        doc["model"] = json!(format!("{}/{}", c.name, c.model));
        own["providers"] = json!({ c.name: c.provider });
    };
    match o.provider.as_deref().map(str::to_lowercase).as_deref() {
        None if interactive && found.iter().all(|f| f.providers.is_empty()) => match choose(&lang, &o).await? {
            Some(c) => add(c),
            None => bail!(Exit(exit::INTERRUPTED, lang.t("import.nothing"))),
        },
        None | Some("none") => {}
        Some(name) => {
            let Some(p) = PRESETS.iter().find(|p| p.name == name) else {
                let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
                let (name, all) = (format!("{name:?}"), names.join(", "));
                bail!(Exit(exit::USAGE, lang.tf("err.unknown_provider", &[("name", &name), ("all", &all)])));
            };
            let url = o.base_url.clone().unwrap_or_else(|| p.url.into());
            if url.is_empty() {
                bail!(Exit(exit::USAGE, lang.tf("err.say_base_url", &[("name", name)])));
            }
            let mut t = json!({"kind": p.kind, "base_url": url,
                "context_window": p.window, "max_output_tokens": p.output});
            if interactive {
                match connect(&lang, p.title, t, p.var, &o).await? {
                    Some((provider, model)) => add(Chosen { name: p.name.into(), provider, model }),
                    None => bail!(Exit(exit::INTERRUPTED, lang.t("import.nothing"))),
                }
            } else {
                let Some(model) = o.model.clone() else {
                    bail!(Exit(exit::USAGE, lang.tf("err.say_model", &[("name", name)])));
                };
                let key = o.api_key.clone().or_else(|| (!p.var.is_empty()).then(|| format!("env:{}", p.var)));
                if let Some(k) = &key {
                    secret::validate_key(k).map_err(|e| Exit(exit::USAGE, e.to_string()))?;
                    t["api_key"] = json!(k);
                }
                t["models"] = json!([model]);
                add(Chosen { name: p.name.into(), provider: t, model });
            }
        }
    }
    doc[settings::OWN] = own;
    let mut left: Vec<Left> = found.iter().flat_map(|f| f.left.clone()).collect();
    if !found.is_empty() {
        let more = import::loose(&found);
        let preview = import::preview(&lang, &found) + &dim(&import::left_text(&lang, &left));
        if !app.global.json {
            print!("{preview}");
        }
        let mut allow = false;
        if interactive && !more.is_empty() {
            let about = import::loose_text(&lang, &more);
            println!("{about}");
            allow = wait(|| import::yes(&lang, &about, "import.ask_loose", false))?;
        }
        let refs: Vec<&Found> = found.iter().collect();
        left.extend(foreign::apply(&mut doc, &refs, allow));
        if interactive {
            wait(|| import::choose_model(&lang, &mut doc))?;
            usable(&lang, &mut doc, &o).await?;
        }
        if interactive && !wait(|| import::yes(&lang, &preview, "import.ask", true))? {
            bail!(Exit(exit::INTERRUPTED, lang.t("import.nothing")));
        }
    }
    let own = &mut doc[settings::OWN].take();
    let policy = o.policy.map_or_else(|| "interactive".into(), |p| p.replace('-', "_"));
    match policy.as_str() {
        "interactive" if !doc["permissions"]["defaultMode"].is_null() => {}
        "interactive" => doc["permissions"]["defaultMode"] = json!("default"),
        "autonomous" => doc["permissions"]["defaultMode"] = json!("auto"),
        "plan" => doc["permissions"]["defaultMode"] = json!("plan"),
        // Claude Code has nothing like them. Its key would come before ours.
        p => {
            if let Some(o) = doc.get_mut("permissions").and_then(Value::as_object_mut) {
                o.remove("defaultMode");
            }
            own["policy"] = json!({"profile": p});
        }
    }
    doc[settings::OWN] = own.take();
    let plans = settings::carry_out_plans(&mut doc, &Value::Null);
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
        keys.find_map(|k| secret::resolve_key(k).err()).map(|e| e.to_string())
    } else {
        Some(import::missing(&doc).join("; ")).filter(|m| !m.is_empty())
    };
    let mut t = lang.tf("init.done", &[("path", &file.display().to_string()), ("program", brand::BIN_NAME)]);
    if plans {
        t.push_str(&format!("\n{}", lang.t("init.plans")));
    }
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
