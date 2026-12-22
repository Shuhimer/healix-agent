use anyhow::Result;
use healix_agent::skills::Skill;
use serde_json::Value;

pub async fn evaluate(_: &Skill) -> Result<Value> {
    anyhow::bail!("not built yet")
}
