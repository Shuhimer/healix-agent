//! The terminal consumes the newest matching sessions first. Old daemons
//! return a single array and know only the archive flag.
use healix_client::{Link, RpcError};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default)]
pub struct Query {
    pub all: bool,
    pub search: Option<String>,
    pub cwd: Option<String>,
    pub running: bool,
    pub limit: Option<usize>,
}

impl Query {
    fn legacy_match(&self, row: &Value) -> bool {
        self.cwd.as_ref().is_none_or(|cwd| row["workspace"] == *cwd)
            && (!self.running
                || matches!(row["state"].as_str(), Some("running" | "waiting_for_input" | "waiting_for_approval")))
            && self.search.as_ref().is_none_or(|term| {
                let term = term.to_ascii_lowercase();
                ["name", "title", "id"]
                    .iter()
                    .any(|key| row[*key].as_str().is_some_and(|s| s.to_ascii_lowercase().contains(&term)))
            })
    }

    pub async fn list(&self, link: &Link) -> Result<Vec<Value>, RpcError> {
        self.matching(link, None).await
    }

    /// The startup chooser can use an older daemon's live directory,
    /// which includes attached sessions even if they are idle.
    pub async fn startup(link: &Link) -> Result<Vec<Value>, RpcError> {
        let query = Self { running: true, ..Default::default() };
        if link.hello().capabilities.iter().any(|c| c == "live_sessions") {
            query.pages(link, json!({"live":true}), None).await
        } else {
            query.list(link).await
        }
    }

    /// A local predicate also lets --continue stop at the first match
    /// without losing directory equivalence through symbolic links.
    pub async fn matching(&self, link: &Link, keep: Option<fn(&Value) -> bool>) -> Result<Vec<Value>, RpcError> {
        if !link.hello().capabilities.iter().any(|c| c == "session_pages") {
            let rows = link.get("session.list", json!({"all":self.all})).await?;
            let Value::Array(rows) = rows else { return Err(RpcError::lost()) };
            return Ok(rows
                .into_iter()
                .filter(|r| self.legacy_match(r) && keep.is_none_or(|f| f(r)))
                .take(self.limit.unwrap_or(usize::MAX))
                .collect());
        }
        let mut params = json!({"page":true,"all":self.all,"search":self.search,"cwd":self.cwd,"running":self.running});
        if keep.is_some() && !self.running {
            params["continuation"] = json!(true);
        }
        self.pages(link, params, keep).await
    }

    async fn pages(
        &self,
        link: &Link,
        mut params: Value,
        keep: Option<fn(&Value) -> bool>,
    ) -> Result<Vec<Value>, RpcError> {
        let instance = link.hello().instance_id;
        let mut sessions = Vec::new();
        let mut seen = HashSet::new();
        let mut cursors = HashSet::new();
        let limit = self.limit.unwrap_or(usize::MAX);
        while sessions.len() < limit {
            // A local predicate may discard a whole page. Use full pages
            // for --continue, even though it needs just one matching row.
            let count = if keep.is_some() { 100 } else { (limit - sessions.len()).min(100) };
            params["limit"] = json!(count);
            let mut page = link.get("session.list", params.clone()).await?;
            if link.hello().instance_id != instance {
                return Err(RpcError::lost());
            }
            let Value::Array(rows) = page["rows"].take() else { return Err(RpcError::lost()) };
            let cursor = page.get("next_cursor").ok_or_else(RpcError::lost)?;
            if rows.len() > count || (rows.is_empty() && !cursor.is_null()) {
                return Err(RpcError::lost());
            }
            for row in rows {
                let id = row["id"].as_str().ok_or_else(RpcError::lost)?;
                if seen.insert(id.to_owned()) && keep.is_none_or(|f| f(&row)) {
                    sessions.push(row);
                    if sessions.len() == limit {
                        return Ok(sessions);
                    }
                }
            }
            if cursor.is_null() {
                break;
            }
            let next = cursor.as_str().ok_or_else(RpcError::lost)?;
            if !cursors.insert(next.to_owned()) {
                return Err(RpcError::lost());
            }
            params["cursor"] = cursor.clone();
        }
        Ok(sessions)
    }
}
