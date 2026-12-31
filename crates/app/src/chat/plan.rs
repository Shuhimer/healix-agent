//! Planning in a conversation: beginning it, and deciding on a plan.
use super::choice::{Choice, Reply};
use super::{Chat, Msg, copy};
use crate::view::{self, bold, dim, red, yellow};
use serde_json::{Value, json};
use std::time::Duration;

/// So long after a key somebody may still be typing.
const MOMENT: Duration = Duration::from_secs(3);

/// Whether a person sees all of the plan that they decide on.
pub fn can_be_seen(q: &Value) -> bool {
    use healix_core::text::{gap, unseen};
    q["plan"]["text"].as_str().is_some_and(|t| !t.trim().is_empty() && unseen(t).is_none() && gap(t).is_none())
}

/// The list under a plan. Texts say what a yes leads to, which depends on
/// what was permitted before. With `typing`, a key may be meant for something
/// else that the person was about to write.
pub(super) fn choice(q: &Value, typing: bool, t: impl Fn(&str) -> String) -> Option<Choice> {
    let plan = q.get("plan").filter(|p| p.is_object())?;
    let edits = plan["can_accept_edits"] == true;
    let after = plan["permission_after"].as_str().unwrap_or("");
    let yes = match after {
        "read_only" => "chat.plan.yes_read_only",
        "autonomous" => "chat.plan.yes_autonomous",
        // Accepting edits is not offered because it is so already.
        _ if !edits && plan["asks_after"] != true => "chat.plan.yes_edits_before",
        _ => "chat.plan.yes_ask",
    };
    if !can_be_seen(q) {
        return Some(Choice::of(&q["id"], vec![(t("chat.plan.no"), Reply::Plan("no"))]));
    }
    let mut rows = vec![(t(yes), Reply::Plan("yes")), (t("chat.plan.no"), Reply::Plan("no"))];
    if edits {
        rows.insert(0, (t("chat.plan.yes_edits"), Reply::Plan("accept_edits")));
    }
    let mut c = Choice::of(&q["id"], rows);
    // Enter alone never lets changes through that nobody is asked about.
    let first = if typing || plan["asks_after"] != true { "no" } else { "yes" };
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
    /// Text was put aside for the question, or keys came a moment ago. Enter
    /// ends what was being written, so that nothing is under way after it.
    pub(super) fn typing(&self) -> bool {
        self.stash.as_ref().is_some_and(|s| !s.text.trim().is_empty())
            || self.last_text.is_some_and(|t| t.elapsed() < MOMENT)
    }

    /// Of a question that was open before this terminal attached. Its event may
    /// be too old to be among those that are shown.
    pub(super) fn show_open_plan(&mut self, events: &Value) {
        let Some(q) = self.question.clone().filter(|q| q["plan"].is_object()) else { return };
        let mut all = events.as_array().into_iter().flatten();
        if !all.any(|e| e["kind"] == "input.requested" && e["payload"]["id"] == q["id"]) {
            self.show(&healix_client::Event {
                seq: 0,
                at: String::new(),
                kind: "input.requested".into(),
                session: self.id.clone(),
                task: None,
                payload: q,
                v: 1,
            });
        }
    }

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
        let task = (!prompt.is_empty()).then(|| {
            let mut p = json!({"session": self.id, "prompt": prompt});
            self.add_pictures(&mut p, prompt);
            self.add_typed(&mut p, prompt);
            (self.submission(format!("/plan {prompt}")), p)
        });
        let told = dim(&self.t("chat.plan.begun"));
        let (link, tx, me, lang) = (self.link.clone(), self.tx.clone(), self.id.clone(), self.app.lang);
        tokio::spawn(async move {
            let v = match link.act_now("session.update", json!({"session": me, "planning": true})).await {
                Ok(v) => v,
                Err(e) => {
                    if let Some((delivery, _)) = task {
                        return delivery.failed(e.into());
                    }
                    let _ = tx.send(Msg::Print(red(&copy::why(lang, &e))));
                    return;
                }
            };
            let _ = tx.send(Msg::Refresh(v));
            let _ = tx.send(Msg::Print(told));
            // Only now: otherwise it would run with what was permitted.
            if let Some((delivery, p)) = task {
                delivery.deliver(&link, p).await;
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
        if self.info["auto_approve"].is_object() {
            return bold("auto-approve");
        }
        if self.info["accept_edits"] == true {
            return bold("accept_edits");
        }
        bold(&view::cell(&self.info["permission"]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_alone_never_permits_the_most() {
        let of = |after: &str, edits: bool, asks: bool, typing: bool| {
            let plan =
                json!({"text": "do it", "permission_after": after, "can_accept_edits": edits, "asks_after": asks});
            choice(&json!({"id": "q", "plan": plan}), typing, |k| k.into()).unwrap()
        };
        let now = |c: &Choice| c.rows[c.at].clone();
        let mut c = of("interactive", true, true, false);
        assert_eq!(c.rows.len(), 3);
        assert_eq!(now(&c), ("chat.plan.yes_ask".into(), Reply::Plan("yes")));
        c.letter('1');
        assert_eq!(now(&c).1, Reply::Plan("accept_edits"));
        c.letter('ㅜ');
        assert_eq!(now(&c).1, Reply::Plan("no"));
        assert_eq!(now(&of("interactive", true, true, true)).1, Reply::Plan("no"), "the key may be meant for a text");
        assert_eq!(now(&of("autonomous", false, false, false)).1, Reply::Plan("no"));
        let c = of("interactive", false, false, false);
        assert_eq!((c.rows[0].0.as_str(), now(&c).1), ("chat.plan.yes_edits_before", Reply::Plan("no")));
        // Edits are asked about by a rule, which accepting them does not change.
        let c = of("interactive", false, true, false);
        assert_eq!(now(&c), ("chat.plan.yes_ask".into(), Reply::Plan("yes")));
        assert_eq!(now(&of("read_only", false, true, false)).0, "chat.plan.yes_read_only");
        // What cannot be seen cannot be agreed to.
        for text in [
            json!(null),
            json!(" "),
            json!("a\u{202e}b"),
            json!("a\u{1b}]\nb"),
            json!(format!("a{}b", "\n".repeat(3000))),
        ] {
            let q = json!({"id": "q", "plan": {"text": text, "permission_after": "interactive", "asks_after": true}});
            let c = choice(&q, false, |k| k.into()).unwrap();
            assert_eq!(c.rows, [("chat.plan.no".to_string(), Reply::Plan("no"))]);
        }
        assert!(choice(&json!({"id": "q", "options": ["a"]}), false, |k| k.into()).is_none());
        assert!(is_yes(" Yes ") && is_yes("네") && !is_yes("yes, but use another name"));
    }
}
