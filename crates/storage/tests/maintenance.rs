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

fn old_session(db: &Db, id: &str) -> Result<()> {
    db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES(?1,'2000','2000')", [id])?;
    Ok(())
}

fn old_task(db: &Db, session: &str, id: &str, state: &str) -> Result<()> {
    db.exec(
        "INSERT INTO agent_tasks(session_id,id,state,prompt,title,created_at,updated_at,finished_at)
         VALUES(?1,?2,?3,'prompt','title','2000','2000',CASE WHEN ?3 IN ('completed','failed','cancelled') THEN '2000' END)",
        [session,id,state],
    )?;
    Ok(())
}

#[test]
fn prune_keeps_unfinished_work_and_the_actual_transcript_until_it_ends() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("work.db");
    let db = Db::open(&path)?;
    let states = [
        "scheduled",
        "queued",
        "paused",
        "waiting_for_dependency",
        "running",
        "recovering",
        "interrupted",
        "retrying",
        "future_state",
    ];
    for state in states {
        old_session(&db, state)?;
        old_task(&db, state, state, state)?;
    }
    let body = r#"{"role":"user","content":"not yet"}"#;
    let seq = db.tx(|c| db.session_store().append(c, "scheduled", "user", body, "2000"))?;
    db.exec("UPDATE agent_tasks SET not_before='2999' WHERE id='scheduled'", [])?;
    old_session(&db, "done")?;
    old_task(&db, "done", "done", "completed")?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 1);
    drop(db);

    let db = Db::open(&path)?;
    assert_eq!(db.count("SELECT count(*) FROM agent_tasks", [])?, states.len() as i64);
    assert_eq!(db.messages("scheduled", false)?, [(seq, body.to_owned())]);
    assert_eq!(db.count("SELECT count(*) FROM sessions WHERE id='done'", [])?, 0);
    db.exec("UPDATE agent_tasks SET state='cancelled', finished_at='2001'", [])?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], states.len());
    Ok(())
}

#[test]
fn prune_keeps_dependencies_and_resumable_limits_even_beyond_twenty_tasks() -> Result<()> {
    let db = Db::memory()?;
    for id in ["waiting", "inputs", "stopped"] {
        old_session(&db, id)?;
    }
    old_task(&db, "waiting", "wait", "waiting_for_dependency")?;
    db.exec(r#"UPDATE agent_tasks SET depends_on='["tsk_full","tail"]' WHERE id='wait'"#, [])?;
    for id in ["tsk_full", "tsk_tail", "spare"] {
        old_task(&db, "inputs", id, "completed")?;
    }
    old_task(&db, "stopped", "limit", "failed")?;
    db.exec("UPDATE agent_tasks SET recovery='limit.steps',started=1 WHERE id='limit'", [])?;
    for i in 0..20 {
        for sid in ["inputs", "stopped"] {
            old_task(&db, sid, &format!("z{sid}{i}"), "cancelled")?;
        }
    }
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 0);
    assert_eq!(db.count("SELECT count(*) FROM agent_tasks WHERE id IN ('tsk_full','tsk_tail','limit')", [])?, 3);
    assert_eq!(db.count("SELECT count(*) FROM agent_tasks WHERE id='spare'", [])?, 0);
    db.exec("UPDATE agent_tasks SET state='completed' WHERE id='wait'", [])?;
    db.exec("UPDATE agent_tasks SET started_at='2001' WHERE id='zstopped0'", [])?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 3);
    Ok(())
}

#[test]
fn prune_preserves_pending_changes_undo_and_active_leases() -> Result<()> {
    let db = Db::memory()?;
    for id in ["mutation", "undo", "busy", "free"] {
        old_session(&db, id)?;
    }
    db.exec(
        "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,mutates,args,status,started_at)
             VALUES('x','mutation','1','write','R3',1,'{}','started','2000')",
        [],
    )?;
    db.exec("INSERT INTO undoing(session_id,by,at) VALUES('undo','operator','2000')", [])?;
    db.exec("INSERT INTO locks VALUES('session:busy','daemon','2999'),('session:free','daemon','2000')", [])?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 1);
    assert_eq!(db.count("SELECT count(*) FROM tool_executions WHERE status='started'", [])?, 1);
    assert_eq!(db.count("SELECT count(*) FROM undoing", [])?, 1);
    assert_eq!(db.count("SELECT count(*) FROM sessions WHERE id='busy'", [])?, 1);
    db.exec("UPDATE tool_executions SET status='ok'", [])?;
    db.exec("DELETE FROM undoing", [])?;
    db.unlock("session:busy", "daemon")?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 3);
    assert_eq!(db.count("SELECT count(*) FROM tool_executions", [])?, 0);
    Ok(())
}

#[test]
fn prune_preserves_bound_and_explicit_prompt_sessions_during_scheduling() -> Result<()> {
    let db = Db::memory()?;
    for id in ["bound", "named", "id", "ses_abcd", "attempt", "free", "named_under"] {
        old_session(&db, id)?;
    }
    db.exec("UPDATE sessions SET name='target' WHERE id='named'", [])?;
    db.exec("UPDATE sessions SET name='____' WHERE id='named_under'", [])?;
    db.exec(
        r#"INSERT INTO schedules(id,name,enabled,spec,prompt_session_id,created_at,updated_at) VALUES
        ('a','a',1,'{}','bound','2000','2000'),
        ('b','b',1,'{"action":{"type":"prompt","session":"target"}}',NULL,'2000','2000'),
        ('c','c',0,'{"action":{"type":"prompt","session":"id"}}',NULL,'2000','2000'),
        ('d','d',1,'{"action":{"type":"prompt","session":"abcd"}}',NULL,'2000','2000'),
        ('f','f',1,'{"action":{"type":"prompt","session":"____"}}',NULL,'2000','2000'),
        ('e','e',1,'bad',NULL,'2000','2000')"#,
        [],
    )?;
    db.exec(
        "INSERT INTO schedule_runs(id,schedule_id,due_at,status,started_at)
             VALUES('run','c','2000','running','2000')",
        [],
    )?;
    old_task(&db, "attempt", "tsk_run-1", "completed")?;
    for i in 0..20 {
        old_task(&db, "attempt", &format!("zz{i}"), "completed")?;
    }
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 1);
    assert_eq!(db.count("SELECT count(*) FROM agent_tasks WHERE id='tsk_run-1'", [])?, 1);
    assert_eq!(db.count("SELECT count(*) FROM sessions WHERE id='free'", [])?, 0);
    db.exec("UPDATE schedules SET enabled=0", [])?;
    db.exec("UPDATE schedule_runs SET status='completed',finished_at='2000'", [])?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 6);
    Ok(())
}

#[test]
fn prune_waits_for_processes_approvals_and_recent_task_activity() -> Result<()> {
    let db = Db::memory()?;
    for id in ["child", "approval", "list", "recent", "expired"] {
        old_session(&db, id)?;
    }
    db.exec("INSERT INTO background_processes VALUES('p','child','test',1,'','running',NULL,'2000',NULL)", [])?;
    db.exec(
        "INSERT INTO grant_lists(id,session_id,items,fingerprint,created_at) VALUES('g','list','[]','fp','2000')",
        [],
    )?;
    let request = db.request_approval(
        "approval",
        None,
        "test",
        &Value::Null,
        "R2",
        "fp",
        "",
        std::time::Duration::from_secs(120),
    )?;
    db.request_approval("expired", None, "test", &Value::Null, "R2", "fp", "", std::time::Duration::ZERO)?;
    // The clock of SQLite on Windows is up to 16 ms behind the one that sets the
    // end, so an approval that ends right now may still look open to it.
    db.exec("UPDATE approvals SET expires_at='2001' WHERE session_id='expired'", [])?;
    old_task(&db, "recent", "new", "completed")?;
    db.exec("UPDATE agent_tasks SET updated_at='2999',finished_at='2999' WHERE id='new'", [])?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 1);
    assert_eq!(db.count("SELECT count(*) FROM sessions WHERE id='expired'", [])?, 0);
    db.exec("UPDATE background_processes SET finished_at='2001',state='lost'", [])?;
    db.exec("UPDATE grant_lists SET status='closed'", [])?;
    db.decide_approval(&request, false, "operator")?;
    db.exec("UPDATE agent_tasks SET updated_at='2001',finished_at='2001' WHERE id='new'", [])?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 4);
    Ok(())
}

#[test]
fn prune_keeps_the_result_of_a_change_until_recovery_can_record_the_answer() -> Result<()> {
    let db = Db::memory()?;
    old_session(&db, "s")?;
    db.exec("UPDATE sessions SET updated_at='2999' WHERE id='s'", [])?;
    old_task(&db, "s", "replay", "recovering")?;
    db.exec("UPDATE agent_tasks SET started=1,started_at='2000' WHERE id='replay'", [])?;
    db.exec(
        "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,mutates,args,status,started_at)
             VALUES('x','s','1','write','R3',1,'{}','ok','2001'),('y','s','2','write','R3',1,'{}','error','2001')",
        [],
    )?;
    assert_eq!(db.retention(30, 180, 365)?["tool_executions"], 0);
    db.exec("UPDATE agent_tasks SET state='completed',finished_at='2002' WHERE id='replay'", [])?;
    assert_eq!(db.retention(30, 180, 365)?["tool_executions"], 2);
    Ok(())
}

#[test]
fn prune_ignores_broken_dependency_lists_and_keeps_known_dependencies() -> Result<()> {
    let db = Db::memory()?;
    for sid in ["broken", "waiting", "needed", "expired"] {
        old_session(&db, sid)?;
    }
    old_task(&db, "broken", "bad", "queued")?;
    old_task(&db, "waiting", "good", "queued")?;
    old_task(&db, "needed", "tsk_out", "completed")?;
    old_task(&db, "expired", "done", "completed")?;
    db.exec("UPDATE agent_tasks SET depends_on='[' WHERE id='bad'", [])?;
    db.exec(r#"UPDATE agent_tasks SET depends_on='["tsk_out"]' WHERE id='good'"#, [])?;
    assert_eq!(db.retention(30, 180, 365)?["sessions"], 1);
    assert_eq!(db.count("SELECT count(*) FROM sessions WHERE id='expired'", [])?, 0);
    assert_eq!(db.count("SELECT count(*) FROM agent_tasks", [])?, 3);
    Ok(())
}
