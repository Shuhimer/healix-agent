//! The most recent, display-only output of a child invocation. Neither the
//! serialized agent status nor the parent's conversation carries this data.
use crate::ui::{CommandWatch, Ui};
use healix_core::{
    new_id,
    redact::{Preview, redact},
    text::strip_ansi,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

const STREAMS: usize = 4;
const BYTES: usize = 2048;

#[derive(Default)]
struct Answer {
    attempt: String,
    public: Preview,
    end: usize,
}

#[derive(Default)]
struct Pipe {
    attempt: String,
    stream: &'static str,
    end: usize,
    text: String,
}

#[derive(Default)]
struct Tail {
    revision: u64,
    queued: bool,
    partial: bool,
    answer: Answer,
    pipes: VecDeque<Pipe>,
}

impl Tail {
    fn append(&mut self, attempt: &str, stream: &'static str, end: usize, text: &str, replace: bool) {
        let i = self.pipes.iter().position(|p| p.attempt == attempt && p.stream == stream);
        let mut pipe = if let Some(i) = i {
            if !replace && self.pipes[i].end >= end {
                return;
            }
            self.pipes.remove(i).unwrap()
        } else {
            if self.pipes.len() == STREAMS {
                self.partial = true;
                self.pipes.pop_front();
            }
            Pipe { attempt: attempt.into(), stream, ..Default::default() }
        };
        if replace {
            pipe.text.clear();
        }
        pipe.end = end;
        let clean = redact(&strip_ansi(text));
        // Bound retained capacity too, including on single, very large writes.
        if clean.len() >= BYTES {
            pipe.text.clear();
            self.partial |= clean.len() > BYTES || !replace;
        }
        pipe.text.push_str(&clean[clean.ceil_char_boundary(clean.len().saturating_sub(BYTES))..]);
        if pipe.text.len() > BYTES {
            pipe.text.drain(..pipe.text.ceil_char_boundary(pipe.text.len() - BYTES));
            self.partial = true;
        }
        self.pipes.push_back(pipe);
        self.revision += 1;
    }
    fn answer(&mut self, delta: &str, complete: bool) {
        if self.answer.attempt.is_empty() {
            self.answer.attempt = new_id("msg");
        }
        let part = if complete {
            self.answer.end = delta.len();
            delta.into()
        } else {
            self.answer.end += delta.len();
            self.answer.public.push(&strip_ansi(delta))
        };
        if !part.is_empty() {
            self.append(&self.answer.attempt.clone(), "assistant", self.answer.end, &part, complete);
        }
        if complete {
            self.answer = Answer::default();
        }
    }
    fn reset(&mut self) {
        self.pipes.retain(|p| p.attempt != self.answer.attempt);
        self.answer = Answer::default();
        self.revision += 1;
    }
}

pub(super) struct Output {
    parent: Arc<dyn Ui>,
    id: String,
    run: String,
    tail: Mutex<Tail>,
    pub(super) token: Arc<()>,
}

impl Output {
    pub(super) fn new(parent: Arc<dyn Ui>, id: String, run: String) -> Arc<Self> {
        Arc::new(Self { parent, id, run, tail: Default::default(), token: Arc::new(()) })
    }
    fn update(self: &Arc<Self>, f: impl FnOnce(&mut Tail)) {
        let mut tail = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        let revision = tail.revision;
        f(&mut tail);
        if revision == tail.revision || tail.queued {
            return;
        }
        tail.queued = true;
        let weak = Arc::downgrade(self);
        // Coalesce before serialization. Never block a command on a subscriber.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Some(output) = weak.upgrade() {
                output.tail.lock().unwrap_or_else(|e| e.into_inner()).queued = false;
                output.parent.child_preview(&output.id, &output.run);
            }
        });
    }
    pub(super) fn text(self: &Arc<Self>, s: &str, complete: bool) {
        self.update(|t| t.answer(s, complete));
    }
    pub(super) fn reset(self: &Arc<Self>) {
        self.update(Tail::reset);
    }
    pub(super) fn command(self: &Arc<Self>) -> Arc<dyn CommandWatch> {
        Arc::new(Watch { attempt: new_id("cmd"), output: Arc::downgrade(self) })
    }
    pub(super) fn snapshot(&self) -> Option<Value> {
        let tail = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        if tail.revision == 0 {
            return None;
        }
        let streams = tail
            .pipes
            .iter()
            .map(|p| json!({"attempt_id":p.attempt,"stream":p.stream,"end":p.end}))
            .collect::<Vec<_>>();
        let text = tail
            .pipes
            .iter()
            .map(|p| {
                if p.stream == "assistant" {
                    p.text.clone()
                } else {
                    format!("[{} {}]\n{}", &p.attempt[p.attempt.len().saturating_sub(6)..], p.stream, p.text)
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(
            json!({"id":self.id,"run_id":self.run,"revision":tail.revision,"partial":tail.partial,"streams":streams,"text":text}),
        )
    }
}

struct Watch {
    output: Weak<Output>,
    attempt: String,
}
impl CommandWatch for Watch {
    fn output(&self, stderr: bool, end: usize, partial: bool, masked: &str) {
        if let Some(out) = self.output.upgrade() {
            out.update(|tail| {
                tail.partial |= partial;
                if !masked.is_empty() {
                    tail.append(&self.attempt, if stderr { "stderr" } else { "stdout" }, end, masked, false);
                }
            });
        }
    }
    fn finish(&self, output: Option<&healix_platform::ExecOutput>) {
        let Some(out) = self.output.upgrade() else {
            return;
        };
        out.update(|tail| {
            // A final, complete capture can repair a missed or unterminated
            // line. Do not expose a suffix cut in the middle of a secret.
            let Some(done) = output.filter(|o| !o.truncated && o.output_bytes == o.stdout.len() + o.stderr.len())
            else {
                tail.partial = true;
                tail.revision += 1;
                return;
            };
            for (stream, text) in [("stdout", &done.stdout), ("stderr", &done.stderr)] {
                if !text.is_empty() && !text.contains("-----BEGIN ") {
                    tail.append(&self.attempt, stream, text.len(), text, true);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_children_never_show_split_secrets_and_do_not_mix_pipes() {
        let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
        for i in 0..secret.len() {
            let mut tail = Tail::default();
            tail.answer(&format!("public {}", &secret[..i]), false);
            tail.answer(&secret[i..], false);
            assert_eq!(tail.pipes[0].text, "public ");
            tail.reset();
            assert!(tail.pipes.is_empty());
        }
        let mut t = Tail::default();
        for i in 0..10000 {
            t.append("a", "stderr", i, "x", false);
            t.append("b", "stdout", i, "가", false);
        }
        assert!(t.partial);
        assert!(t.pipes[0].text.chars().all(|c| c == 'x'));
        assert!(t.pipes[1].text.chars().all(|c| c == '가'));
        t.append("c", "stdout", 1, "\x1b]0;spoof\x07ok", false);
        assert_eq!(t.pipes[2].text, "ok");
        t.append("d", "stdout", 1 << 20, &"z".repeat(1 << 20), false);
        t.append("e", "stderr", 1, "y", false);
        assert_eq!(t.pipes.len(), STREAMS);
        assert!(t.pipes.iter().all(|p| p.text.len() <= BYTES));
    }
}
