//! Choosing the model of a conversation.
use crate::connect::{App, Conn};
use crate::pick::{Item, Picked, pick};
use crate::view::{self, dim, red, yellow};
use anyhow::Result;
use serde_json::json;

pub async fn choose(app: &App, conn: &Conn, session: &str) {
    if let Err(e) = list(app, conn, session).await {
        eprintln!("{}", red(&view::clean(&format!("{e:#}"))));
    }
}

async fn list(app: &App, conn: &Conn, session: &str) -> Result<()> {
    let now = conn.link.get("session.get", json!({"session": session})).await?;
    let now = view::cell(&now["model"]);
    let mut online = false;
    loop {
        if online {
            eprintln!("{}", dim(&app.lang.t("model.asking")));
        }
        let v = conn.link.get("model.list", json!({"online": online})).await?;
        // One model is no choice.
        if !online && v["models"].as_array().is_none_or(|m| m.len() < 2) {
            online = true;
            continue;
        }
        for p in v["problems"].as_array().into_iter().flatten() {
            eprintln!("{}", yellow(&view::cell(p)));
        }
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
        let r = tokio::task::spawn_blocking(move || pick(&title, &keys, &mut items, at, false)).await??;
        match r {
            Picked::More => online = true,
            Picked::Nothing => return Ok(()),
            Picked::These(i) => {
                let v = conn.link.act("session.update", json!({"session": session, "model": all[i[0]]})).await?;
                println!("{}", dim(&app.lang.tf("model.changed", &[("model", &view::cell(&v["model"]))])));
                return Ok(());
            }
        }
    }
}

/// Set up another service without leaving the conversation, and use it here.
pub async fn login(app: &App, conn: &Conn, session: &str) {
    if let Err(e) = add(app, conn, session).await {
        eprintln!("{}", red(&view::clean(&healix_core::redact::redact(&format!("{e:#}")))));
    }
}

async fn add(app: &App, conn: &Conn, session: &str) -> Result<()> {
    let Some(model) = crate::init::add(app).await? else { return Ok(()) };
    let v = conn.link.act("provider.reload", json!({})).await?;
    for p in v["problems"].as_array().into_iter().flatten() {
        eprintln!("{}", yellow(&view::cell(p)));
    }
    let v = conn.link.act("session.update", json!({"session": session, "model": model})).await?;
    println!("{}", dim(&app.lang.tf("model.changed", &[("model", &view::cell(&v["model"]))])));
    Ok(())
}
