//! A choice carries the host and list revision that the operator saw.
use super::*;

/// Before a text of others in a dialog. Every row of it then begins with a line.
pub const QUOTE: &str = "\u{1}";

/// Why an item can only be refused here: the dashboard sends terms for this
/// session and this work, and shows what the daemon says of it.
fn refusal(item: &Value) -> Option<&'static str> {
    if item["whole"] == false {
        Some("dash.grant_not_whole")
    } else if item["least"].as_u64().unwrap_or(0) > 0 {
        Some("dash.grant_in_chat")
    } else {
        (item["grantable"] != true && !once(item)).then_some("dash.grant_not_here")
    }
}
/// Only the call that waits can be approved.
fn once(item: &Value) -> bool {
    item["grantable"] != true && item["similar"].is_null() && !item["approval"].is_null()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub target: Ref,
    pub line: String,
    pub item: Value,
    pub answer: Value,
    pub action: &'static str,
}

impl Ui {
    pub(super) fn grants(&mut self, target: &Ref, data: &Value) {
        let Some(host) = self.host(&target.host) else { return };
        if !host.live() || host.server != target.server {
            return;
        }
        let mut all = Vec::new();
        for list in data["waiting"].as_array().into_iter().flatten() {
            for item in list["items"].as_array().into_iter().flatten() {
                let terms = match item["least"].as_u64().unwrap_or(0) {
                    0 if refusal(item).is_some() => "dash.grant_no_yes",
                    0 if once(item) => "grant.once",
                    0 => "dash.grant_work",
                    1 => "dash.grant_by_subagent",
                    _ => "dash.grant_unattended",
                };
                // Before the summary, which may be cut.
                let more = match item["details"].as_array().map(Vec::len) {
                    Some(0) => String::new(),
                    Some(n) => format!("[+{n}] "),
                    None => "[+?] ".into(),
                };
                let line = format!(
                    "{} · {} · {} · {} · {more}{}",
                    target.host,
                    str(list, "session"),
                    str(item, "risk"),
                    self.t(terms),
                    str(item, "summary")
                );
                let answer = json!({"id":list["id"],"fingerprint":list["fingerprint"],"item_only":true,"reach":"session","until":"work"});
                all.push((
                    line.clone(),
                    Pick::Grant(Box::new(Choice {
                        target: target.clone(),
                        line,
                        item: item.clone(),
                        answer,
                        action: "choose",
                    })),
                ));
            }
        }
        for item in data["grants"].as_array().into_iter().flatten() {
            let line = format!(
                "{} · {} · {} · {} · {} · {}",
                target.host,
                str(item, "session_id"),
                str(item, "reach"),
                str(item, "covers"),
                item["until"].as_str().unwrap_or(str(item, "expires_at")),
                str(item, "summary")
            );
            let answer = json!({"id":item["id"]});
            all.push((
                line.clone(),
                Pick::Grant(Box::new(Choice {
                    target: target.clone(),
                    line,
                    item: item.clone(),
                    answer,
                    action: "withdraw",
                })),
            ));
        }
        if all.is_empty() {
            self.toast(self.t("dash.grant_empty"), false);
            return;
        }
        self.modal =
            Some(Modal::Choose { title: self.t("dash.action.grants"), input: Editor::default(), all, index: 0 });
    }

    pub(super) fn grant_choice(&mut self, mut choice: Choice) {
        let r = &choice.target;
        let Some(h) = self.host(&r.host) else { return };
        if self.readonly || !h.live() || h.server != r.server || h.hello.role != healix_client::Role::Operator {
            self.toast(self.t("dash.readonly_refusal"), true);
            return;
        }
        let dangerous = h.production() || str(&choice.item, "risk") >= "R4";
        let withdraw = choice.action == "withdraw";
        if !withdraw && !h.hello.capabilities.iter().any(|c| c == "grant_item") {
            self.toast(self.t("dash.grant_upgrade"), true);
            return;
        }
        if choice.action == "choose" {
            let mut all = vec![(self.t("dash.grant_back"), Pick::Back)];
            let no = refusal(&choice.item);
            for action in ["refuse", "approve"].into_iter().take(if no.is_some() { 1 } else { 2 }) {
                let mut next = choice.clone();
                next.action = action;
                all.push((self.t(&format!("dash.grant_{action}")), Pick::Grant(Box::new(next))));
            }
            // It is no choice, but it says where there is one.
            all.extend(no.map(|why| (self.t(why), Pick::Back)));
            self.modal = Some(Modal::Choose { title: clean(&choice.line), input: Editor::default(), all, index: 0 });
            return;
        }
        let key = format!("dash.grant_{}", choice.action);
        if !withdraw {
            let n = &choice.item["n"];
            if choice.action == "refuse" {
                choice.answer["refused"] = json!([n]);
            } else {
                choice.answer["chosen"] = json!([{"n":n,"covers":"exact"}]);
            }
        }
        let lines = self.about(&choice, withdraw);
        let read = (choice.action == "approve").then(Read::default);
        let method = if withdraw { "grant.withdraw" } else { "grant.answer" };
        let call =
            Effect::Call(Call { target: r.clone(), method, params: choice.answer, done: self.t("dash.grant_done") });
        self.modal = Some(Modal::Confirm {
            title: self.t(&key),
            lines,
            call,
            server: r.server.clone(),
            word: dangerous.then(|| r.host.clone()),
            input: Editor::default(),
            yes: false,
            scroll: 0,
            read,
        });
    }

    /// All that is known of an item, each part below a name of ours.
    fn about(&self, choice: &Choice, withdraw: bool) -> Vec<String> {
        let (i, mut out) = (&choice.item, vec![choice.line.clone()]);
        if withdraw {
            return out;
        }
        let mut part = |name: &str, texts: Vec<String>| {
            if texts.iter().any(|t| !t.trim().is_empty()) {
                out.push(String::new());
                out.push(self.t(name));
                out.extend(texts.into_iter().map(|t| format!("{QUOTE}{t}")));
            }
        };
        part("dash.grant_operation", vec![str(i, "summary").into()]);
        let details = i["details"].as_array();
        let one = |d: &Value| format!("{} = {}", str(d, "name"), str(d, "text"));
        part("dash.grant_beside", details.into_iter().flatten().map(one).collect());
        part("dash.grant_policy", vec![self.lang.reason(str(i, "reason"))]);
        part("dash.grant_agent", vec![str(i, "why").into()]);
        let cut: u64 = details.into_iter().flatten().filter_map(|d| d["left_out"].as_u64()).sum();
        let notes = [
            details.is_none().then(|| self.t("grant.details_missing")),
            (cut > 0).then(|| self.lang.tf("grant.left_out", &[("n", &cut.to_string())])),
            (i["loads"] == true).then(|| self.t("grant.loads")),
        ];
        for n in notes.into_iter().flatten() {
            out.extend([String::new(), n]);
        }
        out
    }

    pub(super) fn needs_reset(&self, host: &str) -> bool {
        match &self.modal {
            Some(Modal::Choose { all, .. }) => {
                all.iter().any(|(_, p)| matches!(p,Pick::Grant(g) if g.target.host==host))
            }
            Some(Modal::Confirm { call: Effect::Call(c), .. }) => {
                c.target.host == host && c.method.starts_with("grant.")
            }
            _ => false,
        }
    }
}
