//! Cut maintenance short at transaction boundaries and check what a restart sees.
use anyhow::Result;
use healix_storage::Db;
use serde_json::Value;

#[test]
fn interrupted_prune_commits_only_complete_batches_and_resumes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("maintenance.db");
    let db = Db::open(&path)?;
    for i in 0..300 {
        db.exec("INSERT INTO samples VALUES(?1,0,0,0,0)", [format!("2000-{i:03}")])?;
        db.audit("test", "record", "", &Value::Null)?;
    }
    std::thread::sleep(std::time::Duration::from_millis(10));
    db.exec(
        "CREATE TRIGGER fail_later BEFORE DELETE ON audit WHEN OLD.seq=130
        BEGIN SELECT RAISE(ABORT,'simulated interruption'); END",
        [],
    )?;
    assert!(db.retention(1, 1, 0).is_err());
    drop(db);

    let db = Db::open(&path)?;
    assert_eq!(db.count("SELECT count(*) FROM samples", [])?, 0);
    assert_eq!(db.verify_audit()?, Ok(172));
    assert!(db.get("retention_running")?.is_none());
    assert!(db.exec("DELETE FROM audit", []).is_err());
    db.exec("DROP TRIGGER fail_later", [])?;
    for i in 0..300 {
        db.exec("INSERT INTO samples VALUES(?1,0,0,0,0)", [format!("2000-{i:03}")])?;
    }
    assert_eq!(db.retention(1, 1, 0)?["samples"], 300);
    assert_eq!(db.verify_audit()?, Ok(0));
    db.audit("test", "after", "", &Value::Null)?;
    assert_eq!(db.verify_audit()?, Ok(1));
    Ok(())
}

#[test]
fn a_later_cleanup_failure_does_not_roll_back_earlier_entries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Db::open(&dir.path().join("cleanup.db"))?;
    db.exec("INSERT INTO transcript_cleanup VALUES('0/done'),('1/next')", [])?;
    db.exec(
        "CREATE TRIGGER fail_later BEFORE DELETE ON transcript_cleanup WHEN OLD.stream='1/next'
        BEGIN SELECT RAISE(ABORT,'simulated interruption'); END",
        [],
    )?;
    assert!(db.clean_transcripts().is_err());
    assert_eq!(db.count("SELECT count(*) FROM transcript_cleanup", [])?, 1);
    assert_eq!(db.count("SELECT count(*) FROM transcript_cleanup WHERE stream='1/next'", [])?, 1);
    db.exec("DROP TRIGGER fail_later", [])?;
    db.clean_transcripts()?;
    assert_eq!(db.count("SELECT count(*) FROM transcript_cleanup", [])?, 0);
    Ok(())
}
