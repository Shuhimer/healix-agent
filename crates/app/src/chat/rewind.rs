//! Going back to an earlier prompt of a conversation.
use super::transcript::{say, warn};
use crate::connect::{App, Conn};
use crate::pick::{Item, Picked, choose, wait};
use crate::view::{self, dim, green, red, yellow};
use anyhow::Result;
use healix_client::proto::RpcError;
use serde_json::{Value, json};

/// Let the person choose a prompt and what goes back. Returns its text.
pub async fn back(app: &App, conn: &Conn, session: &str) -> Option<String> {
    ask(app, conn, session).await.unwrap_or_else(|e| {
        warn(red(&view::clean(&view::error(&e))));
        None
    })
}

async fn ask(app: &App, conn: &Conn, session: &str) -> Result<Option<String>> {
    let t = |k: &str| app.lang.t(k);
    let count = |k: &str, n: &Value| app.lang.tf(k, &[("n", &n.to_string())]);
    let v = conn.link.get("session.points", json!({"session": session})).await?;
    let points = v["points"].as_array().cloned().unwrap_or_default();
    if points.is_empty() {
        say(dim(&t("rewind.none")));
        return Ok(None);
    }
    let changed = |p: &Value| p["files"].as_u64().unwrap_or(0) > 0;
    let mut items: Vec<Item> = points
        .iter()
        .map(|p| {
            let mut about = vec![view::ago(&p["at"])];
            if changed(p) {
                about.push(count("rewind.changed", &p["files"]));
            }
            if p["conversation"] != true {
                about.push(t("rewind.shortened"));
            }
            Item::new(view::cell(&p["prompt"]), about.join(" · "))
        })
        .collect();
    let mut about = String::new();
    loop {
        let Picked::These(i) = wait(|| choose(&about, &t("rewind.title"), &t("chat.past_keys"), &mut items))? else {
            return Ok(None);
        };
        let p = &points[i[0]];
        // Conversation, files, and how that is called.
        let mut ways = vec![];
        if p["conversation"] == true {
            if changed(p) {
                ways.push((true, true, Item::new(t("rewind.both"), count("rewind.put_back", &p["files"]))));
            }
            let detail = if changed(p) { t("rewind.files_stay") } else { String::new() };
            ways.push((true, false, Item::new(t("rewind.conversation"), detail)));
        }
        if changed(p) {
            ways.push((false, true, Item::new(t("rewind.files"), count("rewind.put_back", &p["files"]))));
        }
        if ways.is_empty() {
            about = yellow(&t("rewind.not_kept"));
            say(&about);
            continue;
        }
        about.clear();
        let limits = dim(&t("rewind.not_undone"));
        say(&limits);
        let title = app.lang.tf("rewind.what", &[("prompt", &view::cell(&p["prompt"]))]);
        let mut what: Vec<Item> = vec![];
        let mut flags = vec![];
        for (talk, files, item) in ways {
            flags.push((talk, files));
            what.push(item);
        }
        let Picked::These(i) = wait(|| choose(&limits, &title, &t("init.keys"), &mut what))? else { continue };
        let (talk, files) = flags[i[0]];
        let p2 =
            json!({"session": session, "point": p["point"], "last": v["last"], "conversation": talk, "files": files});
        if sure(app, conn, "session.rewind", p2, None).await?.is_none() {
            return Ok(None);
        }
        return Ok(Some(view::clean(p["prompt"].as_str().unwrap_or(""))));
    }
}

/// Whether an error is a question to the person.
pub fn asks(e: &RpcError) -> bool {
    matches!(e.data["reason"].as_str(), Some("outside" | "unsettled"))
}

/// Do it, and ask first where that would lose something. `refused` is an answer
/// that came already. Nothing if the person does not want it.
async fn sure(
    app: &App,
    conn: &Conn,
    method: &str,
    mut p: Value,
    mut refused: Option<RpcError>,
) -> Result<Option<Value>> {
    let t = |k: &str| app.lang.t(k);
    loop {
        let e = match refused.take() {
            Some(e) => e,
            None => match conn.link.act(method, p.clone()).await {
                Ok(v) => return Ok(Some(v)),
                Err(e) if asks(&e) => e,
                Err(e) => return Err(e.into()),
            },
        };
        let outside = e.data["reason"] == "outside";
        let (about, title, yes) = if outside {
            let mut about = yellow(&t("undo.outside"));
            for f in e.data["files"].as_array().into_iter().flatten() {
                about.push_str(&format!("\n  {}", view::cell(f)));
            }
            (about, "undo.discard", "undo.discard_yes")
        } else {
            let about = yellow(&app.lang.tf("undo.unsettled", &[("why", &view::cell(&e.data["why"]))]));
            (about, "undo.leave", "undo.leave_yes")
        };
        say(&about);
        let mut items = vec![Item::new(t("undo.no"), ""), Item::new(t(yes), "")];
        if wait(|| choose(&about, &t(title), &t("init.keys"), &mut items))? != Picked::These(vec![1]) {
            say(dim(&t("undo.kept")));
            return Ok(None);
        }
        if !outside {
            conn.link.act("session.leave_files", json!({"session": p["session"]})).await?;
            say(yellow(&t("undo.left")));
            return Ok(None);
        }
        p["discard"] = e.data["files"].clone();
    }
}

pub async fn one_file(app: &App, conn: &Conn, session: &str, path: &str) {
    let t = |k: &str| app.lang.t(k);
    let answer = crate::ops::undo_file(&conn.link, session, path, |diff, title| {
        say(diff);
        let mut options = vec![Item::new(t("undo.no"), ""), Item::new(t("undo.file_yes"), "")];
        Ok(wait(|| choose("", title, &t("init.keys"), &mut options))? == Picked::These(vec![1]))
    })
    .await;
    match answer {
        Ok(Some(v)) => say(format!("{}\n{}", green(&t("chat.undone")), crate::ops::undone(&v))),
        Ok(None) => say(dim(&t("undo.kept"))),
        Err(e) => warn(red(&view::clean(&view::error(&e)))),
    }
}

/// `/undo` and `/redo` that were refused with a question.
pub async fn again(app: &App, conn: &Conn, session: &str, method: &str, e: &RpcError) {
    match sure(app, conn, method, json!({"session": session}), Some(e.clone())).await {
        Ok(Some(v)) => {
            let head = app.lang.t(if method == "session.redo" { "chat.redone" } else { "chat.undone" });
            say(format!("{}\n{}", green(&head), crate::ops::undone(&v)));
        }
        Ok(None) => {}
        Err(e) => warn(red(&view::clean(&view::error(&e)))),
    }
}

/// What happened, for everybody who looks at the session.
pub fn told(app: &App, p: &Value) -> String {
    let files: Vec<String> = p["files"].as_array().into_iter().flatten().map(view::cell).collect();
    let key = if p["conversation"] == true { "rewind.done" } else { "rewind.done_files" };
    let mut out = yellow(&format!("↶ {}", app.lang.tf(key, &[("prompt", &view::cell(&p["prompt"]))])));
    for f in files {
        out.push_str(&dim(&format!("\n  {f}")));
    }
    out
}
