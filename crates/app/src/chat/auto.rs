//! A local, deliberate choice for the attached session. The daemon binds each
//! preview to its controller and options. Never print or persist its token.
use super::choice::Arm;
use super::list::{List, Shown};
use super::{Chat, Item, Menu, place};
use crate::view::{self, cyan, dim, red, yellow};
use anyhow::{Result, ensure};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use healix_core::{redact::redact, text};
use healix_tui::input::Input;
use serde_json::{Value, json};

pub(super) enum Action {
    Inspect,
    Prepare,
    Review,
    Cycle,
    Off,
    OffThenPlan,
}

pub(super) const METHOD: &str = "session.auto_approve";

// A single in-memory challenge, never renewed on activation.
pub(super) struct Prepared {
    request: Value,
    since: std::time::Instant,
}
impl Prepared {
    pub(super) fn expired(&self) -> bool {
        self.since.elapsed().as_secs() >= 120
    }
}

#[derive(Default)]
struct Options {
    cargo: bool,
    node: bool,
    minutes: u8,
    reject: bool,
}

impl Options {
    fn params(&self, session: &str, action: &str) -> Value {
        json!({"session":session,"action":action,"cargo":self.cargo,"node":self.node,
            "minutes":self.minutes,"reject":self.reject})
    }
}

fn identity(v: &str) -> String {
    redact(&view::clean(v)).replace(['\r', '\n', '\t'], " ")
}

impl Chat<'_> {
    fn auto_status(&self, info: &Value) -> String {
        let active = &info["auto_approve"];
        let mut text = if active.is_object() {
            // The live badge disappears on revocation. Keep its exact marker
            // out of historical output, which remains visible afterwards.
            format!(
                "{} · {} {}\n{}",
                self.app.lang.auto_scope(active),
                self.t("browser.autoUses"),
                active["uses"].as_u64().unwrap_or(0),
                self.t("auto.stop")
            )
        } else {
            self.t("auto.off")
        };
        if let Some(rows) = info["rows"].as_array() {
            text.push('\n');
            text.push_str(&self.t(if rows.is_empty() { "browser.autoEmpty" } else { "browser.autoRecent" }));
            for row in rows.iter().take(20) {
                let key = row["reason"]
                    .as_str()
                    .filter(|r| {
                        matches!(*r, "write" | "edit" | "cargo" | "npm" | "outside_scope" | "scope_changed" | "used")
                    })
                    .unwrap_or("unknown");
                text.push_str(&format!(
                    "\n{} · {}",
                    identity(row["at"].as_str().unwrap_or("—")),
                    self.t(&format!("browser.autoReason_{key}"))
                ));
            }
        }
        text
    }

    pub(super) fn auto_badge(&self, active: &Value) -> String {
        let mut badge = self.app.lang.tf("auto.badge", &[("uses", &active["uses"].as_u64().unwrap_or(0).to_string())]);
        if active["cargo"] == true {
            badge.push_str(" Cargo");
        }
        if active["node"] == true {
            badge.push_str(" npm");
        }
        if active["reject"] == true {
            badge.push_str(&format!(" {}", self.t("auto.strict")));
        }
        if active["minutes"].as_u64().unwrap_or_default() > 0
            && let Some(s) = active["remaining_secs"].as_u64()
        {
            let s = s.saturating_sub(self.scope_observed.elapsed().as_secs());
            badge.push_str(&format!(" {}", self.app.lang.tf("auto.remaining", &[("s", &s.to_string())])));
        }
        badge
    }

    // Visibility only. The server validates the live controller, workspace
    // and policy again on preview and confirmation.
    pub(super) fn may_review_auto(&self) -> bool {
        self.mode == "interactive"
            && self.link.state().is_live()
            && !self.busy()
            && !self.plans()
            && self.info["permission"] != "read_only"
            && self.approvals.is_empty()
            && self.question.is_none()
            && self.offer.is_none()
            && self.asking_switch.is_none()
    }

    fn offer_auto(&mut self) {
        if self.mode != "interactive" || !self.editor.buf.is_empty() || self.choosing() || self.asking_switch.is_some()
        {
            return;
        }
        let (option, label) = if self.info["auto_approve"].is_object() {
            ("normal", "auto.revoke")
        } else if self.may_review_auto() {
            ("auto-approve", "auto.review")
        } else {
            return;
        };
        let item = Item { insert: format!("/permissions {option}"), detail: self.t(label), run: true };
        let mut items = vec![item];
        if option == "auto-approve" && self.info["accept_edits"] == true && self.can("session.auto_shortcut") {
            items.push(Item { insert: "/permissions shortcut".into(), detail: self.t("auto.prepare"), run: true });
        }
        self.menu = Menu::new(String::new(), items);
    }

    pub(super) async fn auto_action(&mut self, keys: &mut Input, action: Action) {
        if !self.need(METHOD) {
            return;
        }
        if !self.link.state().is_live() {
            self.print(yellow(&self.t("chat.connection_lost")));
            return;
        }
        if self.mode != "interactive" && !matches!(action, Action::Inspect) {
            self.print(yellow(&self.t("chat.need_control")));
            return;
        }
        if !matches!(action, Action::Cycle | Action::Inspect) {
            self.shortcut = None;
        }
        let r = match action {
            Action::Inspect => {
                let method = if self.can("session.auto_history") { "session.auto_history" } else { "session.get" };
                self.link.get(method, json!({"session":self.id})).await.map(Some).map_err(Into::into)
            }
            Action::Off | Action::OffThenPlan => self
                .link
                .act_now(METHOD, Options::default().params(&self.id, "off"))
                .await
                .map(Some)
                .map_err(Into::into),
            Action::Prepare
                if !self.can("session.auto_shortcut")
                    || !self.may_review_auto()
                    || self.info["accept_edits"] != true
                    || self.info["auto_approve"].is_object() =>
            {
                self.print(yellow(&self.t("auto.prepare_requires")));
                return;
            }
            Action::Cycle if self.shortcut.is_some() => {
                let Some(prepared) = self.shortcut.take() else { return };
                if prepared.expired() || prepared.request["session"] != self.id {
                    self.print(yellow(&self.t("auto.stale")));
                    return;
                }
                self.link.act_now(METHOD, prepared.request).await.map(Some).map_err(Into::into)
            }
            Action::Review | Action::Cycle | Action::Prepare => {
                self.review_auto(keys, matches!(action, Action::Cycle), matches!(action, Action::Prepare)).await
            }
        };
        match r {
            Ok(Some(v)) => {
                self.print(yellow(&self.auto_status(&v)));
                if v["session_seq"].is_number() {
                    self.refresh_session(&v, None);
                } else {
                    self.scope_observed = std::time::Instant::now();
                    self.info["auto_approve"] = v["auto_approve"].clone();
                }
                if matches!(action, Action::Inspect) {
                    self.offer_auto();
                } else if matches!(action, Action::OffThenPlan) && v["auto_approve"].is_null() {
                    // Finish restricting edits before reading the next prompt.
                    let params = json!({"session": self.id, "planning": true});
                    match self.link.act_now("session.update", params).await {
                        Ok(info) => {
                            self.refresh_session(&info, Some(info["session_seq"].as_i64().unwrap_or(0)));
                            self.print(dim(&self.t("chat.plan.begun")));
                        }
                        Err(e) => self.print(red(&view::clean(&e.text(view::screen())))),
                    }
                }
            }
            Ok(None) if self.shortcut.is_some() && matches!(action, Action::Prepare) => {
                self.print(dim(&self.t("auto.prepared")))
            }
            Ok(None) => self.print(dim(&self.t("auto.cancelled"))),
            Err(e) => self.print(red(&identity(&view::error(&e)))),
        }
    }

    async fn review_auto(&mut self, keys: &mut Input, cycle: bool, prepare: bool) -> Result<Option<Value>> {
        let mut options = Options::default();

        'preview: loop {
            let since = std::time::Instant::now();
            let mut p = options.params(&self.id, "preview");
            let v = match self.link.act_now(METHOD, p.clone()).await {
                Ok(v) => v,
                Err(e) => {
                    // Keep the existing route into planning when this
                    // workspace cannot offer temporary approval.
                    if cycle && self.link.state().is_live() {
                        self.plan("");
                    }
                    return Err(e.into());
                }
            };
            let commands = v["commands"] == true;
            let cargo = commands && v["cargo"] == true;
            let node = commands && v["node"] == true;
            ensure!(
                v["token"].as_str().is_some_and(|t| !t.is_empty())
                    && v["workspace"].as_str().is_some_and(|w| !w.is_empty())
                    && v["name"].is_string()
                    && (cargo || !options.cargo)
                    && (node || !options.node),
                self.t("auto.preview_failed")
            );
            if cycle {
                // The mode key selects the one-task file scope only.
                // Reuse the daemon challenge without opening the options UI.
                ensure!(self.link.state().is_live(), self.t("chat.connection_lost"));
                p["action"] = json!("enable");
                p["token"] = v["token"].clone();
                return Ok(Some(self.link.act_now(METHOD, p).await?));
            }
            let mut list = List::open()?;
            let about = format!(
                "{}/{}\n{}\n{}\n{}\n{}",
                identity(&place(&self.kind)),
                identity(v["name"].as_str().unwrap_or_default()),
                identity(v["workspace"].as_str().unwrap_or_default()),
                self.app.lang.auto_scope(&p),
                self.t(if commands { "auto.isolated" } else { "auto.files_only" }),
                self.t("auto.limits")
            );
            let about = if self.info["accept_edits"] == true {
                format!("{about}\n{}", self.t("auto.separate_edits"))
            } else {
                about
            };
            let mut hints = vec![];
            if cargo {
                hints.push("c Cargo".to_owned());
            }
            if node {
                hints.push("n Node".to_owned());
            }
            hints.push(self.t(if prepare { "auto.prepare_keys" } else { "auto.keys" }));
            let hints = hints.join(" · ");
            let mut at = 0;
            let mut arm = Arm::default();
            let mut state = self.link.watch_state();
            loop {
                let entry = |i: usize, width: usize| {
                    let label = self.t(if i == 0 {
                        "auto.cancel"
                    } else if prepare {
                        "auto.prepare"
                    } else {
                        "auto.enable"
                    });
                    let s = text::fit(&label, width.saturating_sub(2));
                    vec![if i == at { cyan(&format!("› {s}")) } else { format!("  {s}") }]
                };
                list.draw(&Shown {
                    about: &about,
                    title: &self.t(if prepare { "auto.prepare" } else { "auto.review" }),
                    count: 2,
                    at,
                    entry: &entry,
                    none: "",
                    keys: (&hints, dim),
                    input: None,
                })?;
                if list.hidden {
                    arm.hidden();
                } else {
                    arm.drawn();
                }
                let key = tokio::select! {
                    r = state.changed() => {
                        if r.is_err() || !state.borrow().is_live() {return Ok(None);}
                        continue;
                    },
                    e = list.next(keys) => e?,
                };
                let Some(Event::Key(k)) = key else {
                    if matches!(key, Some(Event::Resize(..))) {
                        arm.hidden();
                        at = 0;
                    }
                    continue;
                };
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                match k.code {
                    KeyCode::Esc => return Ok(None),
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return Ok(None),
                    KeyCode::PageUp | KeyCode::PageDown => {
                        list.turn(k.code == KeyCode::PageDown);
                    }
                    KeyCode::Up => at = 0,
                    KeyCode::Down if arm.meant(None) => at = 1,
                    KeyCode::Enter if at == 0 => return Ok(None),
                    KeyCode::Enter if arm.meant(None) && self.link.state().is_live() => {
                        p["action"] = json!("enable");
                        p["token"] = v["token"].clone();
                        if prepare {
                            self.shortcut = Some(Prepared { request: p, since });
                            return Ok(None);
                        }
                        return Ok(Some(self.link.act_now(METHOD, p).await?));
                    }
                    KeyCode::Char('c') if cargo => {
                        options.cargo = !options.cargo;
                        continue 'preview;
                    }
                    KeyCode::Char('n') if node => {
                        options.node = !options.node;
                        continue 'preview;
                    }
                    KeyCode::Char(ch @ ('d' | 'f')) if k.modifiers.is_empty() => {
                        options.cargo = cargo;
                        options.node = node;
                        options.minutes = 0;
                        options.reject = ch == 'f';
                        continue 'preview;
                    }
                    KeyCode::Char('t') if !prepare => {
                        options.minutes = match options.minutes {
                            0 => 30,
                            30 => 60,
                            _ => 0,
                        };
                        continue 'preview;
                    }
                    KeyCode::Char('r') => {
                        options.reject = !options.reject;
                        continue 'preview;
                    }
                    _ => {}
                }
            }
        }
    }
}
