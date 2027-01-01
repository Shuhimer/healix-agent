//! Temporary consent belongs to one live operator connection. Never journal a
//! preview, a confirmation or a replayable authorization.
use super::*;
use healix_agent::auto::Scope;

#[derive(Default)]
pub(crate) struct Consent {
    pub(crate) owner: Option<u64>,
    preview: Option<(u64, Instant, String, Scope)>,
}

impl Consent {
    pub(crate) fn admitted(&mut self) {
        self.preview = None;
    }

    pub(super) fn belongs_to(&self, no: u64) -> bool {
        self.owner == Some(no) || self.preview.as_ref().is_some_and(|p| p.0 == no)
    }
}

impl Server {
    /// Notify observers after releasing the lease lock. Expiry is enforced
    /// independently on the hot path even if this refresh is delayed.
    pub(crate) fn expire_auto(&self) {
        let mut ended = Vec::new();
        for (id, l) in lock(&self.leases).iter_mut() {
            if l.consent.owner.is_some() && !self.opened(id).is_some_and(|s| s.live().auto.active()) {
                l.consent.owner = None;
                ended.push(id.clone());
            }
            if l.consent.preview.as_ref().is_some_and(|p| p.1.elapsed() >= Duration::from_secs(120)) {
                l.consent.preview = None;
            }
        }
        for id in ended {
            let _ = self.changed(&id, "session.updated");
        }
    }

    pub(crate) fn revoke_auto(&self, id: &str) {
        if let Some(lease) = lock(&self.leases).get_mut(id) {
            self.clear_auto(id, lease);
        }
    }

    pub(super) fn clear_auto(&self, id: &str, lease: &mut Lease) {
        let notify = lease.consent.owner.is_some();
        lease.consent = Consent::default();
        if !notify {
            return;
        }
        if let Some(s) = self.opened(id) {
            s.live().auto.revoke();
            // No database work under the lease lock.
            self.hub.tell(id, None, "approval.scope_ended", json!({}));
        }
    }

    fn may_enable(&self, i: &healix_agent::SessionInfo) -> Result<()> {
        if i.kind != "chat"
            || i.planning
            || i.profile == Profile::ReadOnly
            || i.status != "active"
            || matches!(i.state.as_str(), "paused" | "stopped")
            || self.safe_mode
            || self.rt.config.shared.dont_ask
            || self.rt.policy.paused()
            || self.workspace_policy(&i.workspace)? == "read_only"
        {
            bail!(Said::new("auto.unavailable"));
        }
        self.require_readable(&i.id)?;
        self.require_quiet(&i.id)
    }

    /// Only an explicit inspection reads the audit log. Bound the scan by
    /// sequence number even when the session has never used this feature.
    pub(super) fn auto_history(&self, id: &str) -> Result<Value> {
        let entries = self.rt.db.rows(
            "SELECT strftime('%Y-%m-%d %H:%M:%S',at) AS at, action, substr(detail,1,512) AS data
             FROM audit WHERE seq > (SELECT max(seq) FROM audit) - 4096
             AND target=?1 AND action IN ('auto.used','auto.refused')
             ORDER BY seq DESC LIMIT 20",
            [id],
        )?;
        let rows: Vec<_> = entries
            .iter()
            .map(|entry| {
                // Never forward untrusted labels, raw audit details, or identifiers.
                let detail = &entry["data"];
                let reason = if entry["action"] == "auto.used" {
                    detail["reason"]
                        .as_str()
                        .or_else(|| detail["tool"].as_str())
                        .filter(|r| matches!(*r, "write" | "edit" | "cargo" | "npm"))
                        .unwrap_or("used")
                } else if detail["reason"] == "scope_changed" {
                    "scope_changed"
                } else {
                    "outside_scope"
                };
                json!({"at":entry["at"],"reason":reason})
            })
            .collect();
        let scope = self.opened(id).map(|s| s.live().auto.summary());
        Ok(json!({"auto_approve":scope,"rows":rows}))
    }

    pub(super) async fn auto_approve(&self, conn: &Conn, p: &Value) -> Result<Value> {
        let i = self.rt.sessions.get(p["session"].as_str().unwrap_or(""))?;
        let id = &i.id;
        self.check_control(conn, id)?;
        let action = p["action"].as_str().unwrap_or("");
        let denied = || Said::new("auto.stale");
        let controls = |l: &Lease| l.client == conn.client && l.user == conn.user && l.gone_since.is_none();
        if !lock(&self.leases).get(id).is_some_and(controls) {
            bail!(denied());
        }
        let fresh = if matches!(action, "preview" | "enable") {
            self.may_enable(&i)?;
            let s = self.session(&i, &Value::Null)?;
            let rt = self.rt.clone();
            Some(
                aside(aside::LIMIT, "auto approval", std::path::Path::new(&i.workspace), move || {
                    rt.auto_scope(&s, true, true)
                })
                .await
                .context(Said::new("auto.unavailable"))?,
            )
        } else {
            None
        };
        {
            let _control = lock(&self.task_control);
            let _one = lock(&self.modes);
            let now = self.rt.sessions.get(id)?;
            if action != "off" {
                self.may_enable(&now)?;
                if i.workspace != now.workspace || i.settings != now.settings || i.profile != now.profile {
                    bail!(denied());
                }
            }
            let conns = lock(&self.conns);
            if conns.get(&conn.no).and_then(|c| c.attached.get(id)) != Some(&AttachMode::Interactive) {
                bail!(denied());
            }
            let mut leases = lock(&self.leases);
            let l = leases.get_mut(id).filter(|l| controls(l)).context(denied())?;
            match action {
                "preview" => {
                    let scope = fresh.context(denied())?;
                    let token = healix_core::new_id("consent");
                    let (cargo, node) = (scope.cargo(), scope.node());
                    l.consent.preview = Some((conn.no, Instant::now(), token.clone(), scope));
                    return Ok(
                        json!({"name":i.label(),"workspace":i.workspace,"commands":cargo||node,"cargo":cargo,"node":node,"token":token}),
                    );
                }
                "enable" => {
                    let (no, at, token, scope) = l.consent.preview.take().context(denied())?;
                    let cargo = p["cargo"].as_bool().context(denied())?;
                    let node = p["node"].as_bool().context(denied())?;
                    let reject = p["reject"].as_bool().context(denied())?;
                    let minutes = p["minutes"].as_u64().context(denied())?;
                    if fresh.as_ref() != Some(&scope)
                        || no != conn.no
                        || at.elapsed() >= Duration::from_secs(120)
                        || p["token"] != token
                        || !matches!(minutes, 0 | 30 | 60)
                        || cargo && !scope.cargo()
                        || node && !scope.node()
                    {
                        bail!(denied());
                    }
                    let s = self.opened(id).context(denied())?;
                    if s.permission() == Profile::ReadOnly {
                        bail!(denied());
                    }
                    s.live().auto.enable(scope.restrict(cargo, node), minutes, reject);
                    if !s.live().auto.active() {
                        bail!(Said::new("auto.unavailable"));
                    }
                    l.consent.owner = Some(conn.no);
                }
                "off" => self.clear_auto(id, l),
                _ => bail!(denied()),
            }
        }
        // Record only validated selections. Never include a preview token.
        let detail = self.opened(id).map(|s| s.live().auto.summary());
        if let Err(e) = self.rt.db.audit(
            &format!("client:{}", conn.user),
            "session.auto_approve",
            id,
            &json!({"action":action,"scope":detail}),
        ) {
            self.revoke_auto(id);
            return Err(e);
        }
        self.updated_summary(id)
    }
}
