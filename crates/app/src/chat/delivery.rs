//! Return a failed submission to the session it came from, even after a
//! switch. Never grant typed-input provenance to a restored prompt.
use super::{Chat, copy};
use crate::admission;
use crate::connect::Exit;
use crate::view::{self, red, yellow};
use healix_client::{Link, RpcError};
use healix_core::Lang;
use healix_tui::editor::{Attached, Text};
use serde_json::Value;
use tokio::sync::mpsc;

pub(super) struct Returns {
    tx: mpsc::UnboundedSender<Failure>,
    pub rx: mpsc::UnboundedReceiver<Failure>,
}

impl Default for Returns {
    fn default() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self { tx, rx }
    }
}

pub(super) struct Submission {
    line: String,
    images: copy::Given,
    tx: mpsc::UnboundedSender<Failure>,
    lang: Lang,
}

pub(super) struct Failure {
    line: String,
    images: copy::Given,
    why: String,
    uncertain: bool,
}

impl Submission {
    /// Keep the original command line instead of restoring expanded model
    /// input, which could itself begin with a shell or slash command.
    pub fn failed(self, e: anyhow::Error) {
        let uncertain = e.downcast_ref::<Exit>().is_some()
            || e.downcast_ref::<RpcError>()
                .is_some_and(|r| r.code == healix_client::proto::code::LOST || r.data["reason"] == "unknown_outcome");
        let why = match e.downcast_ref::<RpcError>() {
            Some(r) => copy::why(self.lang, r),
            None => view::clean(&e.to_string()),
        };
        let _ = self.tx.send(Failure { line: self.line, images: self.images, why, uncertain });
    }

    pub async fn deliver(self, link: &Link, params: Value) -> Option<Value> {
        match admission::prompt(link, self.lang, params).await {
            Ok(t) => Some(t),
            Err(e) => {
                self.failed(e);
                None
            }
        }
    }
}

impl Chat<'_> {
    pub(super) fn submission(&self, line: String) -> Submission {
        Submission { line, images: self.given(), tx: self.returns.tx.clone(), lang: self.app.lang }
    }

    pub(super) fn restore_prompt(&mut self, f: Failure) {
        self.print(red(&f.why));
        let with: Vec<Attached> = self.pictures.recover(f.images);
        let free = !f.uncertain
            && self.mode == "interactive"
            && self.editor.buf.is_empty()
            && self.question.is_none()
            && self.approvals.is_empty()
            && self.stash.is_none()
            && self.asking_switch.is_none()
            && !self.choosing()
            && !self.is_reading();
        let key = if free {
            self.editor.put(Text { text: f.line, with, ..Default::default() });
            "chat.draft_restored"
        } else {
            self.editor.remember(Text { text: f.line, with, ..Default::default() });
            "chat.draft_history"
        };
        self.print(yellow(&self.t(key)));
    }
}
