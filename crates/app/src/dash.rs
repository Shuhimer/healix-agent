//! Starts the dashboard and lends it the session interface.
use crate::cli::Dashboard;
use crate::connect::App;
use anyhow::Result;

pub async fn open(_app: &App, _o: &Dashboard) -> Result<i32> {
    anyhow::bail!("not built yet")
}
