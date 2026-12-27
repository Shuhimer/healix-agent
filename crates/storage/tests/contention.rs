//! Exercise the same Db clone graph as the daemon, with a real WAL file.
use healix_storage::Db;
use std::{sync::mpsc, time::Duration};

#[test]
fn a_blocked_writer_does_not_hold_readers_hostage() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("db")).unwrap();
    db.exec("INSERT INTO kv VALUES('test','committed','now')", []).unwrap();
    let (tx, rx) = mpsc::channel();
    let other = db.clone();
    let mut worker = None;
    let result = db
        .tx(|c| {
            c.execute("UPDATE kv SET value='pending' WHERE key='test'", [])?;
            worker = Some(std::thread::spawn(move || {
                let row = other.row("SELECT value FROM kv WHERE key='test'", []);
                let _ = tx.send(row);
            }));
            Ok(rx.recv_timeout(Duration::from_secs(2)))
        })
        .unwrap();
    worker.unwrap().join().unwrap();
    assert_eq!(result.expect("reader waited for the writer").unwrap().unwrap()["value"], "committed");
    assert_eq!(db.row("SELECT value FROM kv WHERE key='test'", []).unwrap().unwrap()["value"], "pending");
}

#[tokio::test]
async fn saturated_queue_refuses_excess_work_without_blocking_the_runtime() {
    let db = Db::memory().unwrap();
    let (tx, rx) = mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    let first = db.clone();
    let job = tokio::spawn(async move {
        first
            .write_async(move |_| {
                started.send(()).unwrap();
                rx.recv_timeout(Duration::from_secs(10))?;
                Ok(())
            })
            .await
    });
    ready.await.unwrap();
    let mut tasks = Vec::new();
    for _ in 1..64 {
        let d = db.clone();
        tasks.push(tokio::spawn(async move { d.write_async(|_| Ok(())).await }));
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while db.storage_stats()["pending"] != 64 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(db.write_async(|_| Ok(())).await.is_err());
    assert_eq!(db.storage_stats()["rejected"], 1);
    let finish = db.clone();
    let last = tokio::spawn(async move { finish.finish_write(|d| d.set("outcome", "saved")).await });
    tokio::task::yield_now().await;
    assert!(!last.is_finished());
    tx.send(()).unwrap();
    last.await.unwrap().unwrap();
    assert_eq!(db.get("outcome").unwrap().as_deref(), Some("saved"));
    job.await.unwrap().unwrap();
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    assert_eq!(db.storage_stats()["pending"], 0);
}

#[test]
fn real_writer_contention_is_counted_and_never_replays_the_callback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let db = Db::open(&path).unwrap();
    db.with(|c| c.busy_timeout(Duration::from_millis(25))).unwrap();
    let other = healix_storage::rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(db.tx::<()>(|_| panic!("must not run before admission")).is_err());
    assert_eq!(db.storage_stats()["busy"], 1);
    assert!(db.read(|c| c.execute("DELETE FROM kv", [])).is_err());
    other.execute_batch("ROLLBACK").unwrap();
    db.set("after", "ok").unwrap();
    assert_eq!(db.get("after").unwrap().as_deref(), Some("ok"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_synchronous_transaction_yields_the_runtime_worker_to_a_reader() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("db")).unwrap();
    db.set("test", "committed").unwrap();
    let (tx, rx) = mpsc::channel();
    let (start, ready) = tokio::sync::oneshot::channel();
    let writer = db.clone();
    let task = tokio::spawn(async move {
        writer.tx(|_| {
            start.send(()).unwrap();
            Ok(rx.recv_timeout(Duration::from_secs(3)))
        })
    });
    ready.await.unwrap();
    let reader = tokio::spawn(async move {
        let _ = tx.send(db.get("test").unwrap());
    });
    let value = task.await.unwrap().unwrap().expect("runtime worker stalled");
    reader.await.unwrap();
    assert_eq!(value.as_deref(), Some("committed"));
}
