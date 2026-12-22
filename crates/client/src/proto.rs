//! Wire format: JSON-RPC 2.0, one message per line, UTF-8.
//!
//! The first request on a connection is `hello`. Events arrive as `event`
//! notifications for each subscription. See `docs/architecture/protocol.md`.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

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
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), data: Value::Null }
    }
    pub fn lost() -> Self {
        Self::new(code::LOST, "the connection was lost before the server answered")
    }
}
impl From<anyhow::Error> for RpcError {
    fn from(e: anyhow::Error) -> Self {
        match e.downcast::<RpcError>() {
            Ok(e) => e,
            Err(e) => Self::new(code::FAILED, format!("{e:#}")),
        }
    }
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
    let mut line = vec![];
    loop {
        let buf = r.fill_buf().await?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
