use crate::server::Server;
use anyhow::{Result, bail};
use serde_json::Value;

impl Server {
    pub(crate) fn ops_snapshot(&self, _: &mut Value) -> Result<()> {
        Ok(())
    }
    pub(crate) async fn ops_call(&self, method: &str, _: &Value, _by: &str) -> Result<Value> {
        bail!("{method} is not available")
    }
    pub(crate) fn task_ended(&self, _: &Value) {}
    pub(crate) fn approval_waiting(&self, _: &Value) {}
}
