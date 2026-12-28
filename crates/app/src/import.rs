//! Taking over the settings of other coding agents.
use crate::cli::Import;
use crate::connect::{App, Exit, exit};
use crate::pick::{Item, Picked, pick};
use crate::view::{self, bold, clean, dim, yellow};
use anyhow::{Context, Result, bail};
use healix_agent::{agents, instructions, skills};
use healix_core::foreign::{self, Found, IDS, Left, Places};
use healix_core::redact::redact;
use healix_core::{Lang, brand, secret, settings, text};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Limits for copying one skill.
const MAX_FILES: usize = 500;
const MAX_BYTES: u64 = 20 * 1024 * 1024;

/// All agents with something to take over.
pub fn discover() -> Vec<Found> {
    Places::here().map(|p| foreign::discover(&p)).unwrap_or_default()
}

/// The agents that `names` stands for.
pub fn named(found: Vec<Found>, names: &[String]) -> Result<Vec<Found>> {
    let all = names.iter().any(|n| n == "all");
    if let Some(n) = names.iter().find(|n| *n != "all" && !IDS.contains(&n.as_str())) {
        bail!(Exit(
            exit::USAGE,
            view::tf("err.unknown_agent", &[("name", &format!("{n:?}")), ("all", &IDS.join(", "))])
        ));
    }
    if let Some(n) = names.iter().find(|n| *n != "all" && !found.iter().any(|f| f.id == **n)) {
        bail!(view::tf("err.no_agent_settings", &[("name", n)]));
    }
    Ok(found.into_iter().filter(|f| all || names.iter().any(|n| n == f.id)).collect())
}

fn count(v: &Value) -> usize {
    ["allow", "ask", "deny"].iter().filter_map(|k| v["permissions"][k].as_array()).map(Vec::len).sum()
}

/// Let the person choose. `None` if they want none of it.
pub fn choose(lang: &Lang, found: Vec<Found>) -> Result<Option<Vec<Found>>> {
    let mut items: Vec<Item> = found
        .iter()
        .map(|f| {
            let rules = count(&json!(f.shared)) + count(&json!(f.loose));
            let parts = [
                ("import.n.providers", f.providers.len()),
                ("import.n.mcp", f.mcp.len()),
                ("import.n.rules", rules),
                ("import.n.skills", f.skills.len()),
                ("import.n.commands", f.commands.len()),
                ("import.n.agents", f.agents.len()),
            ];
            let t: Vec<String> =
                parts.iter().filter(|p| p.1 > 0).map(|(k, n)| lang.tf(k, &[("n", &n.to_string())])).collect();
            Item::new(f.name, t.join(", "))
        })
        .collect();
    Ok(match pick("", &lang.t("import.found"), &lang.t("import.keys"), &mut items, 0, true)? {
        Picked::These(on) if !on.is_empty() => {
            Some(found.into_iter().enumerate().filter(|(i, _)| on.contains(i)).map(|(_, f)| f).collect())
        }
        _ => None,
    })
}

/// A list of what is taken over, for reading before saying yes.
pub fn preview(lang: &Lang, found: &[Found]) -> String {
    let mut t = String::new();
    let line =
        |k: &str, v: &str| format!("  {}  {}\n", lang.t(k), text::fit(&clean(&redact(v)).replace('\n', " "), 160));
    for f in found {
        t.push_str(&format!("{}\n", bold(f.name)));
        for (n, p) in &f.providers {
            let models = p["models"].as_array().map(Vec::len).unwrap_or(0);
            let url = p["base_url"].as_str().or(p["kind"].as_str()).unwrap_or("");
            let key = p["api_key"].as_str().unwrap_or("-");
            let key = if secret::is_key(key) && key != "-" { "[REDACTED]" } else { key };
            let models = lang.tf("import.n.models", &[("n", &models.to_string())]);
            t.push_str(&line("import.provider", &format!("{n} · {url} · {models} · {key}")));
        }
        for (n, m) in &f.mcp {
            let what: Vec<&str> = m["command"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let what = if what.is_empty() { m["url"].as_str().unwrap_or("").into() } else { what.join(" ") };
            t.push_str(&line("import.mcp", &format!("{n} · {what}")));
        }
        for (e, groups) in f.shared.get("hooks").and_then(Value::as_object).into_iter().flatten() {
            let mut guard = false;
            for h in healix_core::foreign::hooks_in(groups) {
                guard |= e == "PreToolUse" && h.kind == "command";
                let what = text::visible(&h.in_full().0).replace('\n', " ");
                t.push_str(&format!("  {}  {e} · {what}\n", lang.t("import.hook")));
            }
            if guard {
                t.push_str(&format!("  {}\n", lang.t("import.guard")));
            }
        }
        if let Some(c) = f.shared.get("statusLine").and_then(|s| s["command"].as_str()) {
            t.push_str(&line("import.status_line", c));
        }
        if let Some(h) = f.shared.get("apiKeyHelper").and_then(Value::as_str) {
            t.push_str(&line("import.helper", h));
        }
        for k in ["deny", "ask"] {
            let p = f.shared.get("permissions").and_then(|p| p[k].as_array());
            for r in p.into_iter().flatten().filter_map(Value::as_str) {
                t.push_str(&line("import.rule", &format!("{k} {r}")));
            }
        }
        for (k, v) in f
            .shared
            .iter()
            .filter(|(k, _)| !["hooks", "statusLine", "permissions", "apiKeyHelper"].contains(&k.as_str()))
        {
            t.push_str(&line("import.setting", &format!("{k} {v}")));
        }
        let shown = |l: &[(PathBuf, PathBuf)]| l.iter().map(|s| s.0.display().to_string()).collect::<Vec<_>>();
        for (k, names) in [
            ("import.skill", f.skills.iter().map(|s| s.0.clone()).collect()),
            ("import.command", shown(&f.commands)),
            ("import.agent", shown(&f.agents)),
        ] {
            if !names.is_empty() {
                t.push_str(&line(k, &names.join(", ")));
            }
        }
        if let Some(i) = &f.instructions {
            t.push_str(&line("import.instructions", &i.display().to_string()));
        }
    }
    t
}

/// What would take away questions, or nothing.
pub fn loose(found: &[Found]) -> Vec<String> {
    let mut out = vec![];
    for p in found.iter().filter_map(|f| f.loose.get("permissions")) {
        out.extend(
            p["allow"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(|r| format!("allow {r}"))),
        );
        for k in ["defaultMode", "additionalDirectories"] {
            if !p[k].is_null() {
                out.push(format!("{k} {}", p[k]));
            }
        }
    }
    for p in found.iter().filter_map(|f| f.loose.get("sandbox")) {
        out.push(format!("sandbox.filesystem.allowWrite {}", p["filesystem"]["allowWrite"]));
    }
    out
}

pub fn loose_text(lang: &Lang, more: &[String]) -> String {
    format!("{}\n  {}", lang.t("import.loose"), clean(&redact(&more.join("\n  "))))
}

pub fn left_text(lang: &Lang, left: &[Left]) -> String {
    if left.is_empty() {
        return String::new();
    }
    let l: Vec<String> = left
        .iter()
        .map(|l| format!("  {}: {}", clean(&redact(&l.what)), lang.t(&format!("import.why.{}", l.why))))
        .collect();
    format!("{}\n{}\n", lang.t("config.left_out"), l.join("\n"))
}
pub fn left_json(left: &[Left]) -> Value {
    left.iter().map(|l| json!({"what": redact(&l.what), "why": l.why})).collect()
}

/// Copy skills, commands, subagents and instructions next to the settings. What is there
/// stays. Returns what was not copied.
pub fn copy(app: &App, found: &[Found]) -> Vec<Left> {
    let mut left = vec![];
    let dir = &app.paths.config_dir;
    let mut one = |what: String, to: PathBuf, f: &dyn Fn(&Path) -> Result<()>| {
        if to.exists() {
            return left.push(Left { what, why: "exists" });
        }
        if let Err(e) = f(&to) {
            tracing::warn!("{what}: {e:#}");
            left.push(Left { what, why: "invalid" });
        }
    };
    for f in found {
        for (n, from) in &f.skills {
            one(format!("{n} ({})", f.name), dir.join("skills").join(n), &|to| {
                skills::read_file(from)?;
                let mut files = vec![];
                tree(from, Path::new(""), &mut files, &mut 0)?;
                let r = files.iter().try_for_each(|p| put(&from.join(p), &to.join(p)));
                if r.is_err() {
                    // Only what was just made; it did not exist before.
                    let _ = std::fs::remove_dir_all(to);
                }
                r
            });
        }
        for (n, from) in &f.commands {
            one(format!("/{} ({})", n.display(), f.name), dir.join("commands").join(n), &|to| put(from, to));
        }
        for (n, from) in &f.agents {
            one(format!("agents/{} ({})", n.display(), f.name), dir.join("agents").join(n), &|to| {
                agents::valid(from)?;
                put(from, to)
            });
        }
        if let Some(from) = &f.instructions {
            one(from.display().to_string(), dir.join("AGENTS.md"), &|to| {
                // What it names stays where it is.
                let text = std::fs::read_to_string(from)?;
                put(from, to)?;
                let new = instructions::moved(&text, from.parent().context("no directory")?);
                if new != text { Ok(std::fs::write(to, new)?) } else { Ok(()) }
            });
        }
    }
    left
}

fn put(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to.parent().context("no directory")?)?;
    std::fs::copy(from, to)?;
    Ok(())
}

/// The files of a skill. Links inside it could lead anywhere, so they stay.
fn tree(root: &Path, below: &Path, out: &mut Vec<PathBuf>, bytes: &mut u64) -> Result<()> {
    for e in std::fs::read_dir(root.join(below))? {
        let e = e?;
        let (kind, p) = (e.file_type()?, below.join(e.file_name()));
        if kind.is_dir() && e.file_name() != ".git" {
            tree(root, &p, out, bytes)?;
        } else if kind.is_file() {
            *bytes += e.metadata()?.len();
            out.push(p);
        }
        if out.len() > MAX_FILES || *bytes > MAX_BYTES {
            bail!("too large");
        }
    }
    Ok(())
}

/// Every `provider/model` in a settings document.
pub fn models(doc: &Value) -> Vec<String> {
    let all = doc[settings::OWN]["providers"].as_object().into_iter().flatten();
    all.flat_map(|(p, c)| {
        c["models"].as_array().into_iter().flatten().filter_map(move |m| Some(format!("{p}/{}", m.as_str()?)))
    })
    .collect()
}

/// Let the person choose the model to start with, if there are several.
pub fn choose_model(lang: &Lang, doc: &mut Value) -> Result<()> {
    let all = models(doc);
    if all.len() < 2 {
        return Ok(());
    }
    let at = all.iter().position(|m| doc["model"] == *m).unwrap_or(0);
    let mut items: Vec<Item> = all.iter().map(|m| Item::new(m, "")).collect();
    if let Picked::These(i) = pick("", &lang.t("import.model"), &lang.t("import.model_keys"), &mut items, at, false)? {
        doc["model"] = json!(all[i[0]]);
    }
    Ok(())
}

/// Credentials that are not there yet. No program is started to find out.
pub fn missing(doc: &Value) -> Vec<String> {
    let all = doc[settings::OWN]["providers"].as_object().into_iter().flatten();
    all.filter_map(|(n, p)| Some((n, p["api_key"].as_str().filter(|k| !k.starts_with("command:"))?)))
        .filter_map(|(n, k)| secret::resolve_key(k).err().map(|e| format!("{n}: {e}")))
        .collect()
}

/// `about`: what they agree to.
pub fn yes(lang: &Lang, about: &str, key: &str, default: bool) -> Result<bool> {
    let mut items = vec![Item::new(lang.t("import.yes"), ""), Item::new(lang.t("import.no"), "")];
    let r = pick(about, &lang.t(key), &lang.t("init.keys"), &mut items, usize::from(!default), false)?;
    Ok(r == Picked::These(vec![0]))
}

/// `config import` for other agents.
pub fn command(app: &App, o: &Import) -> Result<i32> {
    let lang = &app.lang;
    let interactive = App::interactive() && !o.yes && !app.global.json;
    let found = discover();
    let found = if !o.from.is_empty() {
        named(found, &o.from)?
    } else if found.is_empty() {
        bail!("{}", lang.t("import.none"));
    } else if interactive {
        let Some(f) = choose(lang, found)? else { return Ok(exit::INTERRUPTED) };
        f
    } else {
        let names: Vec<&str> = found.iter().map(|f| f.id).collect();
        bail!(Exit(exit::USAGE, lang.tf("err.say_from", &[("all", &names.join(", "))])));
    };
    let refs: Vec<&Found> = found.iter().collect();
    let mut left: Vec<Left> = found.iter().flat_map(|f| f.left.clone()).collect();
    let more = loose(&found);
    let mut allow = o.allow_rules;
    let shown = preview(lang, &found) + &dim(&left_text(lang, &left));
    let asks = loose_text(lang, &more);
    if !app.global.json {
        print!("{shown}");
        if !more.is_empty() {
            println!("{asks}");
        }
    }
    if interactive && !o.dry_run {
        if !more.is_empty() && !allow {
            allow = yes(lang, &asks, "import.ask_loose", false)?;
        }
        // What was allowed on the command line has not been seen yet.
        let unseen = !more.is_empty() && o.allow_rules;
        let about = if unseen { format!("{asks}\n{shown}") } else { shown };
        if !yes(lang, &about, "import.ask", true)? {
            println!("{}", lang.t("import.nothing"));
            return Ok(exit::INTERRUPTED);
        }
    }
    let mine = app.paths.config_file();
    if o.dry_run {
        let mut doc = json!({});
        foreign::apply(&mut doc, &refs, allow);
        if app.global.json {
            let v = json!({"dry_run": true, "from": o_names(&found), "settings": healix_core::redact::redact_json(&doc),
                "left_out": left_json(&left), "needs_allow_rules": if allow { vec![] } else { more }});
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        return Ok(0);
    }
    let kept = if mine.exists() { Some(crate::local::keep(&mine)?) } else { None };
    let (mut absent, mut plans) = (vec![], false);
    app.edit_config(|doc| {
        let mode = doc["permissions"]["defaultMode"].clone();
        left.extend(foreign::apply(doc, &refs, allow));
        plans = healix_core::settings::carry_out_plans(doc, &mode);
        absent = missing(doc);
        Ok(())
    })?;
    let after = copy(app, &found);
    let names: Vec<&str> = found.iter().map(|f| f.name).collect();
    let mut t = lang.tf("config.imported", &[("from", &names.join(", ")), ("to", &mine.display().to_string())]);
    if let Some(k) = &kept {
        t.push_str(&format!("\n{}", lang.tf("config.kept", &[("path", &k.display().to_string())])));
    }
    if !after.is_empty() {
        t.push_str(&format!("\n{}", left_text(lang, &after).trim_end()));
    }
    if plans {
        t.push_str(&format!("\n{}", lang.t("init.plans")));
    }
    for m in &absent {
        t.push_str(&format!("\n{}", yellow(&lang.tf("init.missing_key", &[("problem", m)]))));
    }
    t.push_str(&format!("\n{}", dim(&lang.tf("import.restart", &[("program", brand::BIN_NAME)]))));
    left.extend(after);
    let v = json!({"from": o_names(&found), "to": mine, "kept": kept, "left_out": left_json(&left),
        "needs_allow_rules": if allow { vec![] } else { more }, "credential_problems": absent});
    app.say(&v, &t);
    Ok(0)
}

fn o_names(f: &[Found]) -> Vec<&'static str> {
    f.iter().map(|f| f.id).collect()
}
