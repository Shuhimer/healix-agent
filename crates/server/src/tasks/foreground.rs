//! Reconcile foreground commands after loss of their owner. No result or
//! permission can be inferred from an unfinished command.
use super::*;
use healix_core::sha256_hex;
use healix_platform::host;
use std::collections::BTreeMap;
use std::io::{Read, Write};

/// One installation-local ID, outside portable backups. A restored
/// database must not provide signal targets on a different host.
fn installation(server: &Server, create: bool) -> Option<String> {
    let path = server.rt.db.path().with_file_name(".command-origin");
    if create && !path.try_exists().ok()? {
        // Publish the whole ID at once. A concurrent first launch may win.
        let mut file = tempfile::NamedTempFile::new_in(path.parent()?).ok()?;
        file.write_all(sha256_hex(new_id("origin")).as_bytes()).ok()?;
        if let Err(e) = file.persist_noclobber(&path)
            && e.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return None;
        }
    }
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.len() != 64 {
        return None;
    }
    let mut id = [0; 64];
    std::fs::File::open(path).ok()?.read_exact(&mut id).ok()?;
    id.iter().all(u8::is_ascii_hexdigit).then(|| String::from_utf8_lossy(&id).into_owned())
}

impl Server {
    /// The creation record can identify the boot. Keep only a digest
    /// associated with this particular launch and its masked description.
    fn binding(&self, origin: &str, start: &Value, identity: &str) -> String {
        let data = json!([
            origin,
            self.server_id,
            start["session_id"],
            start["task_id"],
            start["task_attempt"],
            start["attempt_id"],
            start["pid"],
            start["summary"],
            identity
        ]);
        sha256_hex(data.to_string())
    }

    pub(crate) fn stamp_process(&self, start: &mut Value, pid: u32) {
        start["pid"] = json!(pid);
        if let Some(origin) = installation(self, true) {
            // Bind the origin separately so that even an absent PID can be
            // distinguished from a database restored on another host.
            start["process_origin"] = json!(self.binding(&origin, start, ""));
            start["process_identity"] = json!(host::process_identity(pid).map(|s| self.binding(&origin, start, &s)));
        }
    }

    fn verified_process(&self, p: &Value) -> Option<(u32, String)> {
        let pid = p["pid"].as_u64()?.try_into().ok()?;
        let identity = host::process_identity(pid)?;
        let origin = installation(self, false)?;
        (p["process_identity"] == self.binding(&origin, p, &identity)).then_some((pid, identity))
    }

    fn unfinished_commands(&self, task: &str, attempt: i64) -> Result<BTreeMap<String, Value>> {
        let mut pending = BTreeMap::new();
        let rows = self.rt.db.rows(
            "SELECT kind,payload FROM session_events WHERE task_id=?1
             AND kind IN ('command.started','command.finished','command.moved') ORDER BY seq",
            [task],
        )?;
        for row in rows {
            let p = &row["payload"];
            let Some(id) = p["attempt_id"].as_str() else { continue };
            if row["kind"] == "command.started" {
                if p["task_attempt"] == attempt && p["task_id"] == task {
                    pending.insert(id.to_owned(), p.clone());
                }
            } else {
                pending.remove(id);
            }
        }
        Ok(pending)
    }

    pub(super) fn interrupted_commands(&self, task: &str, attempt: i64) -> Result<Vec<Value>> {
        let pending = self.unfinished_commands(task, attempt)?;
        Ok(pending
            .into_iter()
            .map(|(id, p)| {
                let pid = p["pid"].as_u64().and_then(|n| u32::try_from(n).ok());
                let state = if self.verified_process(&p).is_some() {
                    "running"
                } else if pid.is_some_and(host::process_gone)
                    && installation(self, false).is_some_and(|id| p["process_origin"] == self.binding(&id, &p, ""))
                {
                    "gone"
                } else {
                    "unknown"
                };
                let command = redact(&text::strip_ansi(p["summary"].as_str().unwrap_or_default()));
                json!({"id": id, "pid": p["pid"], "command": command, "state": state})
            })
            .collect())
    }

    pub(crate) fn stop_interrupted(
        &self,
        task: &str,
        command: &str,
        check: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Value> {
        // Resuming changes the task attempt and invalidates the old target.
        let _control = lock(&self.task_control);
        let t = self.task_row(task)?;
        let unavailable = || Said::new("e.interrupted_command_unknown");
        if t["state"] != "interrupted" {
            bail!(unavailable());
        }
        let task = t["id"].as_str().ok_or_else(unavailable)?;
        let attempt = t["attempt"].as_i64().ok_or_else(unavailable)?;
        let p = self.unfinished_commands(task, attempt)?.remove(command).ok_or_else(unavailable)?;
        check(t["session_id"].as_str().ok_or_else(unavailable)?)?;
        let (pid, identity) = self.verified_process(&p).ok_or_else(unavailable)?;
        if !host::stop_verified(pid, &identity) {
            bail!(unavailable());
        }
        Ok(json!({"requested":true, "pid":pid}))
    }
}
