//! What has to hold while nobody watches the daemon.
mod common;
use common::*;
use healix_client::Role;
use healix_core::config::{ChannelConfig, ChannelKind};
use healix_server::{Mode, Options};
use healix_storage::Db;
use serde_json::{Value, json};
use std::time::Duration;

/// The same file, for looking at it and for changing its times.
fn db(h: &Host) -> Db {
    Db::open(&h.paths().database()).unwrap()
}
async fn soon<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..500 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn in_safe_mode_people_are_told_and_nothing_starts() {
    let h = Host::new(json!([]), |c| {
        let (kind, language) = (ChannelKind::Console, None);
        let ch = ChannelConfig { kind, min_severity: "P1".into(), enabled: true, language };
        c.notifications.channels.insert("log".into(), ch);
    });
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "op", Role::Operator).await;
    let check = json!({"type": "command", "command": ["no-such-program-hx"]});
    act(&l, "monitor.create", json!({"spec": {"name": "m", "check": check, "interval_secs": 3600}})).await;
    s.shutdown().await;
    let db = db(&h);
    db.exec("UPDATE monitors SET state='{}'", []).unwrap();
    // One that was waiting when the daemon crashed.
    db.exec("INSERT INTO notifications(id,channel,severity,title,body,dedup_key,next_attempt,created_at) VALUES('n','log','P0','waits','','','2000','2000')", []).unwrap();
    let _s = h.start_in(Options { mode: Mode::Daemon, safe_mode: true }).await;
    soon("both were delivered", || {
        (db.count("SELECT count(*) FROM notifications WHERE status='delivered' AND severity IN ('P0','P1')", [])
            .unwrap()
            == 2)
            .then_some(())
    })
    .await;
    let said = db.row("SELECT * FROM notifications WHERE dedup_key='safe_mode'", []).unwrap().unwrap();
    assert!(said["title"].as_str().unwrap().contains("monitoring is off"), "{said}");
    assert_eq!(
        db.count("SELECT count(*) FROM monitors WHERE json_extract(state,'$.runs') IS NOT NULL", []).unwrap(),
        0
    );
}
