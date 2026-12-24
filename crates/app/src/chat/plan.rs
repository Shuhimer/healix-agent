//! Planning in a conversation: beginning it, and deciding on a plan.
use super::choice::{Choice, Reply};
use super::{Chat, Msg};
use crate::view::{self, bold, dim, red, yellow};
use serde_json::{Value, json};

/// The list under a plan. Texts say what a yes leads to, which depends on
/// what was permitted before.
pub(super) fn choice(q: &Value, t: impl Fn(&str) -> String) -> Option<Choice> {
    let plan = q["plan"].as_object()?;
    let edits = plan["can_accept_edits"] == true;
    let after = plan["permission_after"].as_str().unwrap_or("");
    let yes = match after {
        "read_only" => "chat.plan.yes_read_only",
        "autonomous" => "chat.plan.yes_autonomous",
        // Accepting edits is not offered because it is so already.
        _ if !edits => "chat.plan.yes_edits_before",
        _ => "chat.plan.yes_ask",
    };
    let mut rows = vec![(t(yes), Reply::Plan("yes")), (t("chat.plan.no"), Reply::Plan("no"))];
    if edits {
        rows.insert(0, (t("chat.plan.yes_edits"), Reply::Plan("accept_edits")));
    }
    let mut c = Choice::of(&q["id"], rows);
    // Enter alone never chooses what permits the most.
    let first = if after == "autonomous" { "no" } else { "yes" };
    c.at = c.rows.iter().position(|r| r.1 == Reply::Plan(first)).unwrap_or(0);
    Some(c)
}

/// What somebody types who means a yes. It must not be taken for a wish to
/// change something, and text never agrees.
fn is_yes(s: &str) -> bool {
    matches!(s.trim().to_lowercase().as_str(), "y" | "yes" | "ok" | "예" | "네" | "응" | "ㅇㅇ" | "ㅛ")
}

/// An answer, bound to the plan that was shown.
pub(super) fn answer(session: &str, q: &Value, answer: &str, text: &str) -> Value {
    json!({"session": session, "id": q["id"], "fingerprint": q["plan"]["fingerprint"], "answer": answer, "text": text})
}

impl Chat<'_> {
    pub(super) fn plans(&self) -> bool {
        self.info["planning"] == true
    }

    /// `/plan`, and what is to be planned.
    pub(super) fn plan(&mut self, prompt: &str) {
        if self.mode != "interactive" {
            let m = self.t("chat.need_control");
            self.print(yellow(&m));
            return;
        }
        if !self.need("plan") {
            return;
        }
        let task = (!prompt.is_empty()).then(|| json!({"session": self.id, "prompt": prompt}));
        if task.is_some() {
            self.save_history(prompt);
        }
        let told = dim(&self.t("chat.plan.begun"));
        let (link, tx, me) = (self.link.clone(), self.tx.clone(), self.id.clone());
        tokio::spawn(async move {
            let work = async {
                let v = link.act("session.update", json!({"session": me, "planning": true})).await?;
                let _ = tx.send(Msg::Refresh(v));
                let _ = tx.send(Msg::Print(told));
                // Only now: otherwise it would run with what was permitted.
                if let Some(p) = task {
                    link.act("task.submit", p).await?;
                }
                Ok::<_, healix_client::RpcError>(())
            };
            if let Err(e) = work.await {
                let _ = tx.send(Msg::Print(red(&view::clean(&e.message))));
            }
        });
    }

    /// Text typed under a plan says what should be different.
    pub(super) fn change_plan(&mut self, q: &Value, text: &str) {
        if is_yes(text) {
            let m = self.t("chat.approve_help");
            self.print(yellow(&m));
            return;
        }
        self.call("plan.answer", answer(&self.id, q, "no", text), |_| None);
    }

    /// The level in words of the protocol, for `/permissions`.
    pub(super) fn level(&self) -> String {
        if self.plans() {
            return format!("{} → {}", bold("plan"), view::cell(&self.info["permission_after"]));
        }
        bold(&view::cell(&self.info["permission"]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_alone_never_permits_the_most() {
        let of = |after: &str, edits: bool| {
            let plan = json!({"permission_after": after, "can_accept_edits": edits});
            choice(&json!({"id": "q", "plan": plan}), |k| k.into()).unwrap()
        };
        let now = |c: &Choice| c.rows[c.at].clone();
        let mut c = of("interactive", true);
        assert_eq!(c.rows.len(), 3);
        assert_eq!(now(&c), ("chat.plan.yes_ask".into(), Reply::Plan("yes")));
        c.letter('1');
        assert_eq!(now(&c).1, Reply::Plan("accept_edits"));
        c.letter('ㅜ');
        assert_eq!(now(&c).1, Reply::Plan("no"));
        assert_eq!(now(&of("autonomous", false)).1, Reply::Plan("no"));
        assert_eq!(now(&of("read_only", false)).0, "chat.plan.yes_read_only");
        assert_eq!(now(&of("interactive", false)).0, "chat.plan.yes_edits_before", "it says what it leads to");
        assert!(choice(&json!({"id": "q", "options": ["a"]}), |k| k.into()).is_none());
        assert!(is_yes(" Yes ") && is_yes("네") && !is_yes("yes, but use another name"));
    }
}
