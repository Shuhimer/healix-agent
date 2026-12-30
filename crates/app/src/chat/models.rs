//! Choosing the model of a conversation.
use super::transcript::{say, warn};
use crate::connect::{App, Conn};
use crate::pick::{Item, Picked, pick};
use crate::view::{self, dim, red, yellow};
use anyhow::Result;
use serde_json::json;

pub async fn choose(app: &App, conn: &Conn, session: &str) {
    if let Err(e) = list(app, conn, session).await {
        warn(red(&view::clean(&view::error(&e))));
    }
}

async fn list(app: &App, conn: &Conn, session: &str) -> Result<()> {
    let now = conn.link.get("session.get", json!({"session": session})).await?;
    let now = view::cell(&now["model"]);
    let mut online = false;
    loop {
        if online {
            warn(dim(&app.lang.t("model.asking")));
        }
        let v = conn.link.get("model.list", json!({"online": online})).await?;
        // One model is no choice.
        if !online && v["models"].as_array().is_none_or(|m| m.len() < 2) {
            online = true;
            continue;
        }
        let problems: Vec<String> =
            v["problems"].as_array().into_iter().flatten().map(|p| yellow(&view::cell(p))).collect();
        problems.iter().for_each(warn);
        let problems = problems.join("\n");
        // The names come from the services.
        let all: Vec<String> = v["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| Some(view::clean(m["model"].as_str()?)))
            .collect();
        let mut items: Vec<Item> = v["models"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(&all)
            .map(|(m, name)| {
                let size = m["context_window"].as_u64().unwrap_or(0) / 1000;
                let mark =
                    if m["default"] == true { format!(" · {}", app.lang.t("model.default")) } else { String::new() };
                Item::new(name, format!("{size}k{mark}"))
            })
            .collect();
        let at = all.iter().position(|m| *m == now).unwrap_or(0);
        let title = app.lang.tf("model.choose", &[("model", &now)]);
        let keys = app.lang.t("model.keys");
        let r = tokio::task::spawn_blocking(move || pick(&problems, &title, &keys, &mut items, at, false)).await??;
        match r {
            Picked::More => online = true,
            Picked::Nothing => return Ok(()),
            Picked::These(i) => {
                let v = conn.link.act("session.update", json!({"session": session, "model": all[i[0]]})).await?;
                say(dim(&app.lang.tf("model.changed", &[("model", &view::cell(&v["model"]))])));
                return Ok(());
            }
        }
    }
}

/// Set up another service without leaving the conversation, and use it here.
pub async fn login(app: &App, conn: &Conn, session: &str) {
    if let Err(e) = add(app, conn, session).await {
        warn(red(&view::clean(&healix_core::redact::redact(&view::error(&e)))));
    }
}

async fn add(app: &App, conn: &Conn, session: &str) -> Result<()> {
    let Some(model) = crate::init::add(app).await? else { return Ok(()) };
    let v = conn.link.act("provider.reload", json!({})).await?;
    for p in v["problems"].as_array().into_iter().flatten() {
        warn(yellow(&view::cell(p)));
    }
    let v = conn.link.act("session.update", json!({"session": session, "model": model})).await?;
    say(dim(&app.lang.tf("model.changed", &[("model", &view::cell(&v["model"]))])));
    Ok(())
}

pub async fn effort(app: &App, conn: &Conn, session: &str) {
    if let Err(e) = select_effort(app, conn, session).await {
        warn(red(&view::clean(&view::error(&e))));
    }
}

async fn select_effort(app: &App, conn: &Conn, session: &str) -> Result<()> {
    const LEVELS: [&str; 5] = ["default", "low", "medium", "high", "xhigh"];
    let now = conn.link.get("session.get", json!({"session":session})).await?;
    let mut items: Vec<Item> = LEVELS.iter().map(|level| Item::new(*level, "")).collect();
    let at = LEVELS.iter().position(|l| now["effort"] == *l).unwrap_or(0);
    let title = app.lang.tf("effort.current", &[("level", LEVELS[at])]);
    let keys = app.lang.t("effort.keys");
    let about = app.lang.t("effort.about");
    let r = tokio::task::spawn_blocking(move || pick(&about, &title, &keys, &mut items, at, false)).await??;
    if let Picked::These(i) = r
        && let Some(&n) = i.first()
        && n != at
    {
        let v = conn.link.act("session.update", json!({"session":session,"effort":LEVELS[n]})).await?;
        say(dim(&app.lang.tf("effort.current", &[("level", v["effort"].as_str().unwrap_or("default"))])));
    }
    Ok(())
}
