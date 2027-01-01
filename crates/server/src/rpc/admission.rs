//! Request receipts disclose neither arguments nor the stored reply.
use super::*;

pub(super) fn pending(id: &str) -> RpcError {
    let mut e = RpcError::said(code::BUSY, Said::new("e.request_pending").with("id", public_id(id)));
    e.data["reason"] = json!("unknown_outcome");
    e.data["outcome"] = json!("pending");
    e
}

impl Server {
    pub(super) fn receipt(&self, id: &str) -> Result<Value, RpcError> {
        if lock(&self.inflight).contains_key(id) {
            return Ok(json!({"outcome":"pending"}));
        }
        let row = self.rt.db.row(
            "SELECT CASE WHEN json_type(response,'$.result') IS NOT NULL THEN 'succeeded'
            WHEN json_extract(response,'$.error.data.reason')='unknown_outcome' THEN 'unknown_outcome'
            WHEN json_type(response,'$.error') IS NOT NULL THEN 'failed' ELSE 'unknown_outcome' END AS outcome
            FROM client_requests WHERE request_id=?1",
            [id],
        )?;
        Ok(row.unwrap_or_else(|| json!({"outcome":"unknown_outcome"})))
    }

    pub(super) async fn admit_request(&self, method: &str, id: &str, until: Instant) -> Result<(), RpcError> {
        // A busy recorder must never disable the emergency controls.
        if matches!(
            method,
            "daemon.stop"
                | "task.cancel"
                | "session.interrupt"
                | "session.stop"
                | "policy.pause"
                | "agent.cancel"
                | "agent.cancel_guarded"
                | "process.stop"
        ) {
            return Ok(());
        }
        let (key, action, instance) = (id.to_owned(), method.to_owned(), self.instance_id.clone());
        let cause = self
            .rt
            .db
            .admit(until, move |c| {
                if !repeatable(&action) {
                    c.execute(
                        "INSERT INTO client_requests VALUES(?1,?2,?3,?4)",
                        params![key, action, json!({"started":instance}).to_string(), now()],
                    )?;
                }
                Ok(())
            })
            .await
            .map_err(|e| storage_error(e, id, "admission"))?;
        let Some(cause) = cause else { return Ok(()) };
        let mut e = RpcError::said(code::BUSY, Said::new("e.storage_busy_before_start"));
        e.data["reason"] = json!("storage_busy");
        e.data["cause"] = json!(cause);
        e.data["request_id"] = json!(public_id(id));
        e.data["outcome"] = json!("not_started");
        Err(e)
    }
}

fn public_id(id: &str) -> &str {
    match id.strip_prefix("req_") {
        Some(s) if s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()) => id,
        _ => "-",
    }
}

// An execution error cannot prove whether earlier operations took effect.
pub(super) fn storage_error(error: anyhow::Error, id: &str, phase: &str) -> RpcError {
    use healix_storage::rusqlite::{Error, ffi};
    let cause = match error.downcast_ref::<Error>() {
        Some(Error::SqliteFailure(e, _)) => match e.extended_code.get() {
            ffi::SQLITE_BUSY_SNAPSHOT => "sqlite_busy_snapshot",
            code => match code & 255 {
                ffi::SQLITE_BUSY => "sqlite_busy",
                ffi::SQLITE_LOCKED => "sqlite_locked",
                ffi::SQLITE_FULL => "disk_full",
                ffi::SQLITE_PERM | ffi::SQLITE_READONLY | ffi::SQLITE_AUTH => "permission",
                ffi::SQLITE_CORRUPT | ffi::SQLITE_NOTADB => "corruption",
                ffi::SQLITE_CONSTRAINT => "constraint",
                _ => return error.into(),
            },
        },
        _ => return error.into(),
    };
    let mut e = RpcError::from(error);
    e.data["phase"] = json!(phase);
    e.data["cause"] = json!(cause);
    e.data["request_id"] = json!(public_id(id));
    if phase == "execution" || phase == "lookup" {
        e.data["reason"] = json!("unknown_outcome");
        e.data["outcome"] = json!("unknown_outcome");
    } else {
        e.data["outcome"] = json!("not_started");
    }
    e
}
