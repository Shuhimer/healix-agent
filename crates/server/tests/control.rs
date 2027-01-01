//! A held request journal must leave the RPC executor free to answer pings.
mod common;
use common::*;
use healix_client::Role;
use healix_server::Mode;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn request_records_do_not_block_the_only_runtime_thread() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Standalone).await;
    let client = link(&s, "operator", Role::Operator).await;
    let db = s.rt.db.clone();
    let (release, held) = std::sync::mpsc::channel();
    let (begun, ready) = tokio::sync::oneshot::channel();
    let writer = std::thread::spawn(move || {
        db.tx(|_| {
            begun.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(10)).expect("the control path stalled");
            Ok(())
        })
    });
    ready.await.unwrap();
    let request = request_id();
    let shell = {
        let c = client.clone();
        let p = json!({"session":"missing", "request_id":request});
        tokio::spawn(async move { c.get("session.shell", p).await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while s.rt.db.storage_stats()["pending"] == 0 {
            tokio::task::yield_now().await;
        }
        assert!(!shell.is_finished());
        assert!(get(&client, "ping", json!({})).await["at"].is_string());
    })
    .await
    .expect("the request marker must leave room for a ping");
    release.send(()).unwrap();
    writer.join().unwrap().unwrap();
    let error = shell.await.unwrap().unwrap_err();
    let retry = client.get("session.shell", json!({"session":"missing","request_id":request})).await.unwrap_err();
    assert_eq!(error.message, retry.message);
    assert_eq!(
        s.rt.db
            .count(
                "SELECT count(*) FROM client_requests WHERE request_id=?1 AND json_type(response,'$.error')='object'",
                [&request]
            )
            .unwrap(),
        1
    );
    s.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn receipts_distinguish_waiting_refusal_and_a_finished_change() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Standalone).await;
    let client = link(&s, "operator", Role::Operator).await;
    let observer = link(&s, "viewer", Role::Observer).await;
    let writer = healix_storage::rusqlite::Connection::open(h.paths().database()).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let id = request_id();
    let p = json!({"request_id":id,"name":"record-test","cwd":h.a()});
    let q = json!({"request_id":id});
    let create = {
        let c = client.clone();
        let p = p.clone();
        tokio::spawn(async move { c.get("session.create", p).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let waiting = client.get("request.status", q.clone()).await;
    let answer = tokio::time::timeout(Duration::from_secs(2), create).await;
    writer.execute_batch("ROLLBACK").unwrap();
    let error = answer.expect("admission exceeded two seconds").unwrap().unwrap_err();
    assert_eq!(error.data["outcome"], "not_started");
    assert_eq!(waiting.unwrap()["outcome"], "pending");
    assert_eq!(get(&client, "request.status", q.clone()).await["outcome"], "unknown_outcome");
    assert_eq!(s.rt.db.count("SELECT count(*) FROM sessions WHERE name='record-test'", []).unwrap(), 0);
    let _ = get(&client, "session.create", p).await;
    assert_eq!(get(&client, "request.status", q.clone()).await, json!({"outcome":"succeeded"}));
    assert!(observer.get("request.status", q).await.is_err());
    s.shutdown().await;
}
