//! Eligibility checks run inside each DELETE. Removing a session cascades to
//! its tasks, so both types of deletion have to keep the same work.

/// An interrupted task can be resumed. A limit stop looks like a failure to
/// older clients, but a person can still continue it until another turn starts.
/// A running schedule needs the result of its attempt for crash recovery even
/// when the task has already finished.
///
/// Use ranges on agent_tasks_state to skip the completed and cancelled rows.
/// NOT IN here would scan the entire task history for each expired session.
/// Unrecognized states stay protected.
const REQUIRED: &str = "
    WITH unfinished AS MATERIALIZED (
        SELECT t.id, t.depends_on FROM agent_tasks t INDEXED BY agent_tasks_state
        WHERE t.state<'cancelled'
           OR (t.state>'cancelled' AND t.state<'completed')
           OR (t.state>'completed' AND t.state<'failed')
           OR t.state>'failed'
           OR (t.state='failed' AND t.recovery GLOB 'limit.*'
               AND t.started=1 AND t.depth=0 AND t.origin IN ('operator','standalone')
               AND (t.deadline IS NULL OR t.deadline>?3)
               AND NOT EXISTS (SELECT 1 FROM agent_tasks later WHERE later.session_id=t.session_id
                               AND later.started_at>t.finished_at))
    ),
    dependencies(id) AS MATERIALIZED (
        SELECT d.value FROM unfinished u,
            json_each(CASE WHEN json_valid(u.depends_on) THEN u.depends_on ELSE '[]' END) d
        WHERE d.type='text'
    ),
    required(id) AS (
        SELECT id FROM unfinished
        UNION ALL SELECT 'tsk_' || id || '-' || attempt FROM schedule_runs WHERE status='running'
    )";

// Older tasks may refer to the end of a task ID.
const DISPENSABLE: &str = "
    t.id NOT IN (SELECT id FROM required)
    AND NOT EXISTS (SELECT 1 FROM dependencies d WHERE substr(t.id,-length(d.id))=d.id COLLATE NOCASE)";

/// A schedule can own its session or refer to one by name, ID or suffix.
/// Include an in-flight last run even when the schedule has disabled itself.
/// An unreadable spec must not stop cleanup of unrelated sessions.
pub(super) fn sessions() -> String {
    format!(
        "{REQUIRED},
         scheduled(bound,target) AS MATERIALIZED (
            SELECT prompt_session_id, CASE WHEN json_valid(spec) THEN json_extract(spec,'$.action.session') END
            FROM schedules WHERE enabled=1 OR id IN (SELECT schedule_id FROM schedule_runs WHERE status='running')
         )
         SELECT s.id FROM sessions s WHERE s.updated_at<?1
           AND NOT EXISTS (SELECT 1 FROM agent_tasks t WHERE t.session_id=s.id
                           AND (t.updated_at>=?1 OR NOT ({DISPENSABLE})))
           AND NOT EXISTS (SELECT 1 FROM scheduled WHERE bound=s.id OR target=s.id OR target=s.name
                           OR (length(target)>=4 AND substr(s.id,-length(target))=target COLLATE NOCASE))
           AND NOT EXISTS (SELECT 1 FROM locks WHERE resource='session:'||s.id
                           AND expires_at>?3)
           AND NOT EXISTS (SELECT 1 FROM undoing WHERE session_id=s.id)
           AND NOT EXISTS (SELECT 1 FROM tool_executions WHERE session_id=s.id AND status='started' AND mutates=1)
           AND s.id NOT IN (SELECT session_id FROM background_processes WHERE finished_at IS NULL)
           AND NOT EXISTS (SELECT 1 FROM grant_lists WHERE session_id=s.id AND status='open')
           AND s.id NOT IN (SELECT session_id FROM approvals WHERE session_id IS NOT NULL AND status='pending'
                           AND expires_at>?3)"
    )
}

/// Also keep what a grant ends with, and prompts that used up picture numbers.
pub(super) fn tasks() -> String {
    format!(
        "{REQUIRED},
         recent(id) AS MATERIALIZED (SELECT id FROM (SELECT id, row_number() OVER
             (PARTITION BY session_id ORDER BY created_at DESC, id DESC) n FROM agent_tasks) WHERE n<=20)
         SELECT t.id FROM agent_tasks t WHERE t.finished_at<?1 AND {DISPENSABLE}
            AND t.id NOT IN (SELECT id FROM recent)
            AND t.id NOT IN (SELECT task_id FROM grants WHERE task_id IS NOT NULL)
            AND t.prompt NOT LIKE '%[Image #%'"
    )
}

/// Recovery looks up even successful and failed calls when a turn was cut
/// short before the matching tool answer reached the transcript. Missing
/// evidence would look like a call that never ran.
pub(super) const TOOLS: &str = "
    SELECT e.id FROM tool_executions e WHERE e.started_at<?1
    AND NOT (e.status='started' AND e.mutates=1 AND EXISTS (SELECT 1 FROM sessions WHERE id=e.session_id))
    AND e.session_id NOT IN (SELECT session_id FROM agent_tasks
                             WHERE state NOT IN ('completed','failed','cancelled')
                             AND (started_at IS NOT NULL OR started=1))";

#[cfg(test)]
mod tests {
    use crate::{Db, Result};
    use rusqlite::params;

    #[test]
    fn eligibility_changes_at_the_approval_deadline_on_the_callers_clock() -> Result<()> {
        let db = Db::memory()?;
        db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES('old','2000','2000')", [])?;
        let id = db.request_approval(
            "old",
            None,
            "test",
            &serde_json::Value::Null,
            "R2",
            "fp",
            "",
            std::time::Duration::ZERO,
        )?;
        let deadline = "2999-01-01T00:00:00.001Z";
        db.exec("UPDATE approvals SET expires_at=?1 WHERE id=?2", params![deadline, id])?;
        let sql = format!("SELECT count(*) FROM ({} LIMIT ?2)", super::sessions());
        let eligible = |at: &str| db.count(&sql, params!["2020", 1, at]);
        assert_eq!(eligible("2999-01-01T00:00:00.000Z")?, 0);
        assert_eq!(eligible(deadline)?, 1);
        Ok(())
    }
}
