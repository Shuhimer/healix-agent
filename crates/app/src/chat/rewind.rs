//! Going back to an earlier prompt of a conversation.
use crate::connect::{App, Conn};
use crate::pick::{Item, Picked, choose, wait};
use crate::view::{self, dim, red, yellow};
use anyhow::Result;
use serde_json::{Value, json};

/// Let the person choose a prompt and what goes back. Returns its text.
pub async fn back(app: &App, conn: &Conn, session: &str) -> Option<String> {
    ask(app, conn, session).await.unwrap_or_else(|e| {
        eprintln!("{}", red(&view::clean(&format!("{e:#}"))));
        None
    })
}

async fn ask(app: &App, conn: &Conn, session: &str) -> Result<Option<String>> {
    let t = |k: &str| app.lang.t(k);
    let count = |k: &str, n: &Value| app.lang.tf(k, &[("n", &n.to_string())]);
    let v = conn.link.get("session.points", json!({"session": session})).await?;
    let points = v["points"].as_array().cloned().unwrap_or_default();
    if points.is_empty() {
        println!("{}", dim(&t("rewind.none")));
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
    loop {
        let Picked::These(i) = wait(|| choose(&t("rewind.title"), &t("chat.past_keys"), &mut items))? else {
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
            println!("{}", yellow(&t("rewind.not_kept")));
            continue;
        }
        println!("{}", dim(&t("rewind.not_undone")));
        let title = app.lang.tf("rewind.what", &[("prompt", &view::cell(&p["prompt"]))]);
        let mut what: Vec<Item> = vec![];
        let mut flags = vec![];
        for (talk, files, item) in ways {
            flags.push((talk, files));
            what.push(item);
        }
        let Picked::These(i) = wait(|| choose(&title, &t("init.keys"), &mut what))? else { continue };
        let (talk, files) = flags[i[0]];
        let p2 =
            json!({"session": session, "point": p["point"], "last": v["last"], "conversation": talk, "files": files});
        conn.link.act("session.rewind", p2).await?;
        return Ok(Some(view::clean(p["prompt"].as_str().unwrap_or(""))));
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
