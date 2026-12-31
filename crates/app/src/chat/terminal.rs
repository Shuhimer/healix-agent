//! Local terminal state. Only translated states and a bounded workspace leaf enter titles;
//! session names, prompts and tool arguments cannot become terminal commands.
use super::Chat;
use crate::{connect::App, view};
use crossterm::event::{DisableFocusChange, EnableFocusChange};
use crossterm::queue;
use healix_core::{brand, config::Theme, settings};
use serde_json::json;
use std::io::{Write, stdout};

pub(super) struct Terminal {
    supported: bool,
    pub(super) title: bool,
    shown: Option<&'static str>,
    listen: bool,
    unfocused: bool,
    last_approval: String,
    last_done: String,
}

fn workspace_label(path: &str) -> String {
    // A remote daemon may use the other platform's separators.
    let leaf = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("");
    if matches!(leaf, "" | "." | "..") || leaf.ends_with(':') {
        return String::new();
    }
    let clean: String = leaf
        .chars()
        .filter(|c| !c.is_control() && healix_core::text::unseen(c.encode_utf8(&mut [0; 4])).is_none())
        .collect();
    let redacted = healix_core::redact::redact(clean.trim());
    healix_core::text::fit(&redacted.chars().take(64).collect::<String>(), 32)
}

impl Terminal {
    pub fn new(app: &App, title: Option<bool>) -> Self {
        let supported = App::interactive() && !app.global.json && std::env::var("TERM").as_deref() != Ok("dumb");
        let listen = supported
            && app.config.ui.notify_unfocused
            && !app.config.notifications.channels.values().any(|c| c.enabled);
        Self {
            supported,
            title: title.unwrap_or(app.config.ui.title),
            shown: None,
            listen,
            unfocused: false,
            last_approval: String::new(),
            last_done: String::new(),
        }
    }

    pub fn start(&mut self) {
        if self.listen {
            self.listen = queue!(stdout(), EnableFocusChange).and_then(|()| stdout().flush()).is_ok();
        }
    }

    pub fn focus(&mut self, focused: bool) {
        self.unfocused = self.listen && !focused;
    }

    pub fn notify(&mut self, approval: bool, id: &str) {
        if !self.listen || id.is_empty() {
            return;
        }
        let last = if approval { &mut self.last_approval } else { &mut self.last_done };
        if last != id {
            id.clone_into(last);
            if self.unfocused {
                let _ = stdout().write_all(b"\x07").and_then(|()| stdout().flush());
            }
        }
    }

    pub(super) fn pause(&mut self) {
        self.restore();
        if self.listen {
            let _ = queue!(stdout(), DisableFocusChange);
            let _ = stdout().flush();
        }
        self.unfocused = false;
    }
    fn restore(&mut self) {
        if self.shown.take().is_some() {
            let _ = stdout().write_all(b"\x1b[23;0t").and_then(|()| stdout().flush());
        }
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        self.pause();
    }
}

impl Chat<'_> {
    pub(super) fn title(&mut self) {
        if !self.terminal.supported || !self.terminal.title {
            return;
        }
        let key = if !self.link_state.is_live() {
            "chat.reconnecting"
        } else if !self.approvals.is_empty() || self.offer.is_some() {
            "chat.doing.waiting_for_approval"
        } else if self.question.is_some() {
            "chat.doing.waiting_for_input"
        } else if self.running.is_some() || self.shells > 0 {
            "chat.doing.running"
        } else {
            "dash.state.idle"
        };
        if self.terminal.shown == Some(key) {
            return;
        }
        let save = if self.terminal.shown.is_none() { "\x1b[22;0t" } else { "" };
        let mut status = self.t(key);
        let leaf = workspace_label(self.info["workspace"].as_str().unwrap_or_default());
        if !leaf.is_empty() {
            status.push_str(" · ");
            status.push_str(&leaf);
        }
        self.terminal.shown = Some(key);
        let _ =
            write!(stdout(), "{save}\x1b]2;{} · {status}\x1b\\", brand::DISPLAY_NAME).and_then(|()| stdout().flush());
    }

    pub(super) fn appearance(&mut self, cmd: &str, arg: &str) {
        let (setting, value) = match (cmd, arg) {
            ("title", "on" | "off") => ("ui.title", json!(arg == "on")),
            ("theme", "auto" | "dark" | "light" | "mono") => ("ui.theme", json!(arg)),
            _ => return self.print(self.t(&format!("chat.help.{cmd}"))),
        };
        if let Err(e) = self.app.edit_config(|doc| Ok(settings::set(doc, &settings::full_key(setting), value)?)) {
            return self.print(view::red(&view::clean(&view::error(&e))));
        }
        if cmd == "title" {
            self.terminal.title = arg == "on";
            if !self.terminal.title {
                self.terminal.restore();
            }
            self.print(self.t(&format!("chat.title.{arg}")));
        } else {
            let theme = serde_json::from_value::<Theme>(json!(arg)).unwrap_or_default();
            view::appearance(theme, self.app.config.ui.ascii);
            self.print(self.app.lang.tf("chat.theme", &[("theme", arg)]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::workspace_label;

    #[test]
    fn title_uses_only_a_bounded_safe_workspace_leaf() {
        assert_eq!(workspace_label("/private/parent/my-app/"), "my-app");
        assert_eq!(workspace_label("C:\\private\\work\u{202e}\x07\x1b\u{2067}\n"), "work");
        assert_eq!(workspace_label("/"), "");
        assert_eq!(workspace_label("C:\\"), "");
        assert!(healix_core::text::width(&workspace_label(&"가".repeat(100))) <= 32);
        assert!(workspace_label(&"\u{301}".repeat(200)).chars().count() <= 64);
    }
}
