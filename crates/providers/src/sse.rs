//! Server-sent events decoding shared by the HTTP adapters.
use crate::ProviderError;
use futures::StreamExt;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Largest accepted single event, a guard against endless lines.
const MAX_EVENT: usize = 16 * 1024 * 1024;

/// Incremental parser. Works on bytes because a multi-byte character may be
/// split between network chunks.
#[derive(Default)]
pub struct Parser {
    line: Vec<u8>,
    data: String,
}

impl Parser {
    /// Feed bytes and call `f` for the data of every completed event.
    pub fn push<E>(&mut self, bytes: &[u8], mut f: impl FnMut(&str) -> Result<(), E>) -> Result<(), E> {
        for &b in bytes {
            if b != b'\n' {
                self.line.push(b);
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let line = line.strip_suffix(b"\r").unwrap_or(&line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let d = std::mem::take(&mut self.data);
                    f(&d)?;
                }
            } else if let Some(d) = line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(&String::from_utf8_lossy(d.strip_prefix(b" ").unwrap_or(d)));
            }
        }
        Ok(())
    }

    /// Deliver a final event that was not followed by a blank line.
    pub fn finish<E>(&mut self, mut f: impl FnMut(&str) -> Result<(), E>) -> Result<(), E> {
        self.push(b"\n\n", &mut f)
    }

    fn size(&self) -> usize {
        self.line.len() + self.data.len()
    }
}

/// Read an event stream to its end.
pub async fn read(
    resp: reqwest::Response,
    idle: Duration,
    cancel: &CancellationToken,
    mut f: impl FnMut(&str) -> Result<(), ProviderError>,
) -> Result<(), ProviderError> {
    let mut body = resp.bytes_stream();
    let mut p = Parser::default();
    loop {
        let next = tokio::select! {
            n = tokio::time::timeout(idle, body.next()) => n,
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
        };
        match next {
            Err(_) => return Err(ProviderError::Timeout(format!("no data for {}s", idle.as_secs()))),
            Ok(None) => return p.finish(&mut f),
            Ok(Some(Err(e))) => return Err(ProviderError::from_reqwest(e)),
            Ok(Some(Ok(b))) => p.push(&b, &mut f)?,
        }
        if p.size() > MAX_EVENT {
            return Err(ProviderError::Malformed("stream event too large".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_survive_any_chunking() {
        let src = "event: x\r\ndata: {\"t\":\"안녕\"}\r\n\r\n: comment\ndata: a\ndata: b\n\ndata: [DONE]".as_bytes();
        for size in [1, 2, 3, 7, 100] {
            let mut got = vec![];
            let mut p = Parser::default();
            let mut f = |s: &str| -> Result<(), ()> {
                got.push(s.to_string());
                Ok(())
            };
            for c in src.chunks(size) {
                p.push(c, &mut f).unwrap();
            }
            p.finish(&mut f).unwrap();
            assert_eq!(got, ["{\"t\":\"안녕\"}", "a\nb", "[DONE]"], "chunk size {size}");
        }
    }
}
