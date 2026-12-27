//! A choice carries the host and list revision that the operator saw.
use super::*;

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
                let line = format!(
                    "{} · {} · {} · {} · {}",
                    target.host,
                    str(list, "session"),
                    str(item, "risk"),
                    self.t("dash.grant_work"),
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
            for action in ["refuse", "approve"] {
                let mut next = choice.clone();
                next.action = action;
                all.push((self.t(&format!("dash.grant_{action}")), Pick::Grant(Box::new(next))));
            }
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
        let method = if withdraw { "grant.withdraw" } else { "grant.answer" };
        let call =
            Effect::Call(Call { target: r.clone(), method, params: choice.answer, done: self.t("dash.grant_done") });
        self.modal = Some(Modal::Confirm {
            title: self.t(&key),
            lines: vec![choice.line, str(&choice.item, "reason").into(), str(&choice.item, "why").into()],
            call,
            server: r.server.clone(),
            word: dangerous.then(|| r.host.clone()),
            input: Editor::default(),
            yes: false,
            scroll: 0,
        });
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
