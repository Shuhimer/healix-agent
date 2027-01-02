//! Wire format: JSON-RPC 2.0, one message per line, UTF-8.
//!
//! The first request on a connection is `hello`. Events arrive as `event`
//! notifications for each subscription. See `docs/architecture/protocol.md`.
use healix_core::Lang;
use healix_core::i18n::Said;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// A fresh task's durable id for a task.submit request without join.
pub fn submitted_task(request: &str) -> String {
    format!("tsk_{}", request.trim_start_matches("req_"))
}

pub const PROTOCOL: u32 = 1;
/// Oldest version this program still understands.
pub const PROTOCOL_MIN: u32 = 1;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// May look at everything it is allowed to see but change nothing.
    Observer,
    #[default]
    Operator,
}

/// Answer to `hello`: who the server is and what it offers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hello {
    pub protocol: u32,
    /// Permanent identity of the daemon's data.
    pub server_id: String,
    /// Changes whenever the daemon starts.
    pub instance_id: String,
    pub version: String,
    pub role: Role,
    pub capabilities: Vec<String>,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub user: String,
    pub pid: u32,
    pub started_at: String,
    pub client_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Increases over all sessions of one daemon.
    pub seq: i64,
    pub at: String,
    pub kind: String,
    #[serde(default)]
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    pub payload: Value,
    /// Version of the payload schema.
    #[serde(default = "one")]
    pub v: u32,
}
fn one() -> u32 {
    1
}

/// Update the current session from a tool event. Older servers report
/// only the tool that just ended.
pub fn tool_progress(session: &mut Value, started: bool, payload: &Value) {
    if payload["active_tool"].is_string() {
        session["tool"] = payload["active_tool"].clone();
        session["activity"] = payload["activity"].clone();
        session["tools_running"] = payload["tools_running"].clone();
        session["changed_files"] = payload["changed_files"].clone();
    } else {
        session["tool"] = if started { payload["tool"].clone() } else { json!("") };
        session["activity"] = if started { payload["activity"].clone() } else { json!("waiting_for_model") };
        session["tools_running"] = Value::Null;
    }
}

/// Which events a subscription delivers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    /// Session or empty for all.
    pub session: String,
    pub task: String,
    /// Kinds or prefixes ending in `.`; empty means all.
    pub kinds: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error, Serialize, Deserialize)]
#[error("{message}")]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

/// How a word that stands for a picture in a prompt begins: `[Image #1]`.
pub const IMAGE: &str = "[Image #";

/// The numbers of such words in a text.
pub fn image_numbers(s: &str) -> impl Iterator<Item = usize> {
    s.split(IMAGE).skip(1).filter_map(|r| {
        let n = r.split_once(']')?.0;
        (n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit())).then(|| n.parse().ok())?
    })
}

pub mod code {
    pub const PARSE: i32 = -32700;
    pub const INVALID: i32 = -32600;
    pub const NO_METHOD: i32 = -32601;
    pub const FAILED: i32 = -32000;
    /// The role or policy does not permit this.
    pub const DENIED: i32 = -32001;
    /// Another client controls the session.
    pub const CONTROLLED: i32 = -32002;
    pub const INCOMPATIBLE: i32 = -32003;
    /// A limit is reached; try later.
    pub const BUSY: i32 = -32004;
    /// Not part of the protocol: the connection ended before the answer came.
    pub const LOST: i32 = 1;
    /// Not part of the protocol: a long request that the connection did not
    /// survive several times. `data` has its size in `mb`.
    pub const UNSENT: i32 = 2;
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), data: Value::Null }
    }
    pub fn lost() -> Self {
        Self::new(code::LOST, "the connection was lost before the server answered")
    }
}
impl RpcError {
    /// One that people are told in their own language.
    pub fn said(code: i32, said: Said) -> Self {
        let mut e = Self::from(anyhow::Error::new(said));
        e.code = code;
        e
    }
    /// The message in this language. One without a key, or one that is not
    /// known here, stays as it is.
    pub fn text(&self, lang: Lang) -> String {
        let key = self.data["say"].as_str().unwrap_or("");
        // Only sentences that refuse something: a daemon on another machine
        // may not put other words of ours in the place of its message.
        // This single readiness refusal predates the error prefixes. Never
        // accept arbitrary doctor messages (including positive diagnoses).
        let refusal = key.starts_with("e.") || key.starts_with("err.") || key == "doctor.coding_required";
        if lang == Lang::En || !refusal || lang.t(key) == key {
            return self.message.clone();
        }
        let args = self.data["args"].as_object().into_iter().flatten().filter_map(|(k, v)| {
            let v = v.as_str()?;
            Some((k.as_str(), v))
        });
        let args: Vec<(&str, &str)> = args.collect();
        // A state and a reason of the protocol have their own words.
        let words: Vec<(&str, String)> = args
            .iter()
            .map(|(k, v)| match *k {
                "state" => (*k, lang.word("dash.state", v)),
                "reason" => (*k, lang.reason(v)),
                _ => (*k, v.to_string()),
            })
            .collect();
        let words: Vec<(&str, &str)> = words.iter().map(|(k, v)| (*k, v.as_str())).collect();
        // What a cause added to the sentence stays.
        let (english, said) = (Lang::En.tf(key, &args), lang.tf(key, &words));
        // A sentence that another version words differently, or without what it
        // is made of, is shown as it came.
        match self.message.contains(&english) {
            true => self.message.replace(&english, &said),
            false => self.message.clone(),
        }
    }
}

impl From<anyhow::Error> for RpcError {
    fn from(e: anyhow::Error) -> Self {
        match e.downcast::<RpcError>() {
            Ok(e) => e,
            Err(e) => {
                let data = e.downcast_ref::<Said>().map_or(Value::Null, Said::data);
                Self { code: code::FAILED, message: format!("{e:#}"), data }
            }
        }
    }
}

/// A text that came with a name and values, such as a line of a list of what
/// is wrong, in this language. An older server sends neither.
pub fn in_words(lang: Lang, text: &str, say: &Value) -> String {
    RpcError { code: code::FAILED, message: text.into(), data: say.clone() }.text(lang)
}

pub fn request(id: u64, method: &str, params: &Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}
pub fn response(id: &Value, r: Result<Value, RpcError>) -> String {
    match r {
        Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    }
    .to_string()
}
pub fn notification(sub: &str, e: &Event) -> String {
    json!({"jsonrpc": "2.0", "method": "event", "params": {"sub": sub, "event": e}}).to_string()
}

/// Read one line of at most [`MAX_FRAME`] bytes. `None` at the end of the
/// stream; an incomplete last line is discarded.
pub async fn read_frame<R: AsyncBufRead + Unpin>(r: &mut R) -> std::io::Result<Option<String>> {
    read_frame_within(r, Duration::MAX).await
}

/// The same, but fails if nothing at all arrives for so long. A long frame may
/// take longer on a slow line.
pub async fn read_frame_within<R: AsyncBufRead + Unpin>(
    r: &mut R,
    silence: Duration,
) -> std::io::Result<Option<String>> {
    let mut line = vec![];
    loop {
        let buf = tokio::time::timeout(silence, r.fill_buf()).await??;
        if buf.is_empty() {
            return Ok(None);
        }
        let (n, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        if line.len() + n > MAX_FRAME {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame exceeds the size limit"));
        }
        line.extend_from_slice(&buf[..n]);
        r.consume(n);
        if done {
            let s = String::from_utf8(line)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "frame is not UTF-8"))?;
            return Ok(Some(s));
        }
    }
}

/// Stable fields clients can use from session.create, session.get and session.list.
/// The server also sends optional display details.
#[derive(Debug, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub name: String,
    pub workspace: String,
    pub state: String,
    pub model: Option<String>,
    pub permission: healix_core::config::Profile,
    pub controller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controlled_by_me: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_task_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_reason: Option<String>,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_edits: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_approve: Option<Value>,
}

/// Review fields can be absent for paths no longer safe to restore.
#[derive(Debug, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub state: String,
    pub changed_since: bool,
    pub diff: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_undo: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct Compaction {
    pub compacted: bool,
    pub before: Option<u64>,
    pub after: Option<u64>,
}

/// A complete run of UTF-8 characters starting at a requested byte offset.
#[derive(Debug, Serialize, Deserialize)]
pub struct TaskResultPage {
    pub text: String,
    pub total: u64,
}

/// Common fields of task.get, task.list and the end of a task.
#[derive(Debug, Deserialize)]
pub struct TaskSummary {
    pub id: String,
    pub session: String,
    pub state: String,
    pub prompt: String,
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_answer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_pictures() {
        let s = "[Image #3] and [Image #12], [Image #x] [Image #] [Image #+1] [Image #1234567] [Image #4";
        assert_eq!(image_numbers(s).collect::<Vec<_>>(), [3, 12]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_frame_is_not_a_silent_line() {
        use tokio::io::AsyncWriteExt;
        let (mut a, b) = tokio::io::duplex(64);
        tokio::spawn(async move {
            for _ in 0..10 {
                a.write_all(b"xxx").await.unwrap();
                tokio::time::sleep(Duration::from_secs(50)).await;
            }
            a.write_all(b"\npart").await.unwrap();
            std::future::pending::<()>().await;
        });
        let mut r = tokio::io::BufReader::new(b);
        let limit = Duration::from_secs(60);
        assert_eq!(read_frame_within(&mut r, limit).await.unwrap().unwrap().len(), 31);
        let e = read_frame_within(&mut r, limit).await.unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn frames_are_bounded_and_partial_lines_ignored() {
        let mut r = tokio::io::BufReader::new("한글\n{}\npartial".as_bytes());
        assert_eq!(read_frame(&mut r).await.unwrap().unwrap(), "한글\n");
        assert_eq!(read_frame(&mut r).await.unwrap().unwrap(), "{}\n");
        assert!(read_frame(&mut r).await.unwrap().is_none());
        let big = vec![b'x'; MAX_FRAME + 1];
        assert!(read_frame(&mut tokio::io::BufReader::new(&big[..])).await.is_err());
        assert!(read_frame(&mut tokio::io::BufReader::new(&b"\xff\n"[..])).await.is_err());
    }
}

#[cfg(test)]
mod said_tests {
    use super::*;

    #[test]
    fn a_refusal_of_the_daemon_is_said_in_the_persons_language() {
        let said = Said::new("e.no_task").with("id", "\"x\"");
        let e = RpcError::from(anyhow::Error::new(said).context("outer"));
        assert_eq!(e.message, "outer: no task \"x\"");
        assert_eq!(e.text(Lang::En), e.message);
        assert_eq!(e.text(Lang::Ko), format!("outer: {}", Lang::Ko.tf("e.no_task", &[("id", "\"x\"")])));
        // Another sentence of the catalog, missing arguments and changed wording
        // leave the message as it is.
        for data in [
            serde_json::json!({"say": "said.approved", "args": {}}),
            serde_json::json!({"say": "e.no_task", "args": {}}),
            serde_json::json!({"say": "e.the_prompt_is_empty", "args": {}}),
        ] {
            let e = RpcError { code: code::FAILED, message: "the operation was refused".into(), data };
            assert_eq!(e.text(Lang::Ko), "the operation was refused");
        }
        // An unknown one is shown as it is.
        let e = RpcError::new(code::FAILED, "something else");
        assert_eq!(e.text(Lang::Ko), "something else");
    }
}
