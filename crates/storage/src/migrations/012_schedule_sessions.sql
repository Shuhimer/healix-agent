-- A display name is not an identity. Deleting a session releases the binding.
ALTER TABLE schedules ADD COLUMN prompt_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL;
CREATE UNIQUE INDEX schedules_prompt_session ON schedules(prompt_session_id) WHERE prompt_session_id IS NOT NULL;

-- Carry over only unambiguous automatic sessions, using actual runs as evidence.
-- If old schedules shared a session, leave its history alone and start fresh.
WITH pairs AS (
    SELECT DISTINCT r.schedule_id, t.session_id
    FROM schedule_runs r
    JOIN agent_tasks t ON t.id = 'tsk_' || r.id || '-' || r.attempt
    JOIN sessions s ON s.id = t.session_id
    WHERE s.kind = 'schedule'
), owned AS (
    SELECT * FROM pairs
    WHERE session_id IN (SELECT session_id FROM pairs GROUP BY session_id HAVING count(*) = 1)
      AND schedule_id IN (SELECT schedule_id FROM pairs GROUP BY schedule_id HAVING count(*) = 1)
)
UPDATE schedules SET prompt_session_id = owned.session_id
FROM owned
WHERE schedules.id = owned.schedule_id AND json_valid(spec)
  AND json_extract(spec, '$.action.type') = 'prompt'
  AND json_extract(spec, '$.action.session') IS NULL;
