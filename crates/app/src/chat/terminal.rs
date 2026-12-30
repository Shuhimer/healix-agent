//! Local terminal state. Titles are selected from fixed translations, so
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
        let status = self.t(key);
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
