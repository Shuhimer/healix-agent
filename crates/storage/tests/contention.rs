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

#[test]
fn backup_copies_committed_rows_while_a_writer_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("db")).unwrap();
    db.set("test", "committed").unwrap();
    let dest = dir.path().join("backup");
    let (tx, rx) = mpsc::channel();
    let other = db.clone();
    let copy = dest.clone();
    std::thread::scope(|s| {
        let result = db
            .tx(|c| {
                c.execute("UPDATE kv SET value='pending' WHERE key='test'", [])?;
                s.spawn(move || tx.send(other.backup(&copy)).unwrap());
                Ok(rx.recv_timeout(Duration::from_secs(2)))
            })
            .unwrap();
        result.expect("backup waited for the writer").unwrap();
    });
    assert_eq!(Db::open(&dest).unwrap().get("test").unwrap().unwrap(), "committed");
}

#[test]
fn status_distinguishes_current_writer_pressure_from_past_contention() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let db = Db::open(&path).unwrap();
    db.with(|c| c.busy_timeout(Duration::from_millis(25))).unwrap();
    let other = healix_storage::rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(db.set("key", "old").is_err());
    assert!(db.storage_stats()["write_failure_ms"].is_u64());
    other.execute_batch("ROLLBACK").unwrap();
    db.set("key", "new").unwrap();
    let stats = db.storage_stats();
    assert!(stats["write_failure_ms"].is_null());
    assert!(stats["last_write_ms"].is_u64());
    assert_eq!(stats["busy"], 1);
    db.tx(|_| {
        assert!(db.storage_stats()["active_write_ms"].is_u64());
        Ok(())
    })
    .unwrap();
}

#[test]
fn wal_sample_is_available_without_a_checkpoint_or_a_writer() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("db")).unwrap();
    db.set("key", "value").unwrap();
    db.tx(|_| {
        db.sample_wal();
        let stats = db.storage_stats();
        assert!(stats["wal_sample_ms"].is_u64(), "{stats}");
        assert!(stats["wal_bytes"].as_u64().unwrap() > 0);
        assert!(stats["wal_frames"].as_u64().unwrap() > stats["checkpointed_frames"].as_u64().unwrap());
        Ok(())
    })
    .unwrap();
}

#[tokio::test]
async fn a_full_maintenance_queue_still_admits_a_lease_and_a_receipt() {
    let db = Db::memory().unwrap();
    let ttl = Duration::from_secs(60);
    assert!(db.lock("session:x", "owner", ttl).unwrap());
    let (release, wait) = mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    let first = db.clone();
    let job = tokio::spawn(async move {
        first
            .write_async(move |_| {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(10))?;
                Ok(())
            })
            .await
    });
    ready.await.unwrap();
    let mut requests = Vec::new();
    for _ in 1..64 {
        let b = db.clone();
        requests.push(tokio::spawn(async move { b.write_async(|d| d.set("sample", "ok")).await }));
    }
    let until = async |count: u64| {
        tokio::time::timeout(Duration::from_secs(3), async {
            while db.storage_stats()["waiting_writes"] != count {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    };
    until(63).await;
    assert!(db.set("refused", "x").is_err());
    let final_db = db.clone();
    let receipt = tokio::spawn(async move { final_db.finish_write(|d| d.set("result", "saved")).await });
    let lease = db.clone();
    let renew = std::thread::spawn(move || lease.renew("session:x", "owner", ttl));
    until(65).await;
    assert!(db.storage_stats()["oldest_write_wait_ms"].is_u64());
    release.send(()).unwrap();
    job.await.unwrap().unwrap();
    assert!(renew.join().unwrap().unwrap());
    receipt.await.unwrap().unwrap();
    for task in requests {
        task.await.unwrap().unwrap();
    }
    assert_eq!(db.get("result").unwrap().as_deref(), Some("saved"));
    assert_eq!(db.get("refused").unwrap(), None);
    assert_eq!(db.storage_stats()["waiting_writes"], 0);
}

#[test]
fn nested_writer_is_rejected_without_waiting_for_itself() {
    let db = Db::memory().unwrap();
    db.tx(|_| {
        assert!(db.set("nested", "bad").is_err());
        Ok(())
    })
    .unwrap();
    assert!(db.get("nested").unwrap().is_none());
}

#[tokio::test]
async fn an_admission_timeout_cannot_leave_a_late_writer_behind() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("db")).unwrap();
    let (release, wait) = mpsc::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    let first = db.clone();
    let job = tokio::spawn(async move {
        first
            .write_async(move |_| {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(10))?;
                Ok(())
            })
            .await
    });
    ready.await.unwrap();
    let writer = db.clone();
    let deadline = std::time::Instant::now() + Duration::from_millis(250);
    let change = tokio::spawn(async move {
        writer
            .admit(deadline, |c| {
                c.execute("INSERT INTO kv VALUES('late','bad','now')", [])?;
                Ok(())
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        while db.storage_stats()["admitting"] != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(db.storage_stats()["pending"], 2);
    assert_eq!(change.await.unwrap().unwrap(), Some("writer_mutex"));
    release.send(()).unwrap();
    job.await.unwrap().unwrap();
    db.set("after", "ok").unwrap();
    assert_eq!(db.storage_stats()["pending"], 0);
    assert!(db.get("late").unwrap().is_none());
}
