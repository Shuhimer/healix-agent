//! What the conversation and the dashboard say about a text that was copied.
use healix_core::Lang;
use healix_platform::clipboard::{Problem, Put};
use std::io::Write;

/// Ask the terminal if that is still to be done. Only for the one that draws.
pub fn finish(r: &Result<Put, Problem>) {
    if let Ok(Put::Sent(Some(sequence))) = r {
        let mut o = std::io::stdout();
        let _ = o.write_all(sequence.as_bytes());
        let _ = o.flush();
    }
}

pub fn problem(lang: Lang, p: &Problem) -> String {
    lang.tf(&format!("clip.{}", p.code()), &[("detail", &healix_core::redact::redact(p.detail()))])
}

/// The outcome for the person. Copied is only what is certain.
pub fn told(lang: Lang, r: &Result<Put, Problem>, what: &str) -> String {
    match r {
        Ok(Put::Copied) => lang.tf("clip.copied", &[("what", what)]),
        Ok(Put::Sent(_)) => lang.tf("clip.sent", &[("what", what)]),
        Err(Problem::Empty) => lang.t("clip.nothing"),
        Err(Problem::Long) => lang.t("clip.long_copy"),
        Err(p) => problem(lang, p),
    }
}
