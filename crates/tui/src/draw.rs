//! Turns the state into cells. Reads only what is already in memory.
use crate::app::*;
use crate::keys::Action;
use crate::model::*;
use crate::rows::{self, Tone, View};
use healix_client::LinkState;
use healix_core::{brand, text};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line as Text, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};
use serde_json::Value;

const ASCII: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

struct Look {
    theme: healix_core::config::Theme,
    color: bool,
    ascii: bool,
}
impl Look {
    fn tone(&self, t: Tone) -> Style {
        let s = Style::default();
        use healix_core::config::Theme;
        match (t, self.color) {
            (Tone::Busy, true) if self.theme == Theme::Light => s.fg(Color::Blue),
            (Tone::Warn, true) if self.theme == Theme::Light => s.fg(Color::Magenta),
            (Tone::Dim, true) if self.theme == Theme::Dark => s.fg(Color::Gray),
            (Tone::Busy, true) if self.theme == Theme::Dark => s.fg(Color::LightCyan),
            (Tone::Good, true) if self.theme == Theme::Dark => s.fg(Color::LightGreen),
            (Tone::Plain, _) => s,
            (Tone::Strong, _) => s.add_modifier(Modifier::BOLD),
            (Tone::Dim, true) => s.fg(Color::DarkGray),
            (Tone::Good, true) => s.fg(Color::Green),
            (Tone::Busy, true) => s.fg(Color::Cyan),
            (Tone::Warn, true) => s.fg(Color::Yellow),
            (Tone::Bad, true) => s.fg(Color::Red).add_modifier(Modifier::BOLD),
            (Tone::Bad, false) => s.add_modifier(Modifier::BOLD),
            (_, false) => s,
        }
    }
    fn selected(&self, focused: bool) -> Style {
        if focused {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default().add_modifier(Modifier::UNDERLINED)
        }
    }
    fn pick(&self, unicode: &'static str, ascii: &'static str) -> &'static str {
        if self.ascii { ascii } else { unicode }
    }
    fn block<'a>(&self, title: String, focused: bool) -> Block<'a> {
        let b = Block::new().borders(Borders::ALL).border_set(if self.ascii { ASCII } else { border::PLAIN });
        b.border_style(self.tone(if focused { Tone::Busy } else { Tone::Dim }))
            .title(Span::styled(format!(" {title} "), self.tone(if focused { Tone::Strong } else { Tone::Plain })))
    }
    fn spark(&self, data: &std::collections::VecDeque<u64>, width: usize) -> String {
        let marks: Vec<char> =
            if self.ascii { " .:-=+*#".chars().collect() } else { "▁▂▃▄▅▆▇█".chars().collect() };
        let skip = data.len().saturating_sub(width);
        data.iter()
            .skip(skip)
            .map(|v| marks[(*v as usize * (marks.len() - 1)).div_ceil(100).min(marks.len() - 1)])
            .collect()
    }
}

/// Write one line into the buffer, cut at the edge without splitting wide characters.
fn put(buf: &mut Buffer, x: u16, y: u16, width: u16, s: &str, style: Style) {
    if width == 0 || !buf.area.contains((x, y).into()) {
        return;
    }
    let s = text::fit(s, usize::from(width.min(buf.area.right() - x)));
    buf.set_stringn(x, y, s, usize::from(width), style);
}

pub fn draw(f: &mut Frame, ui: &mut Ui) {
    let look = Look { theme: ui.theme, color: ui.color, ascii: ui.ascii };
    let area = f.area();
    ui.size = (area.width, area.height);
    if area.width < 20 || area.height < 5 {
        put(f.buffer_mut(), area.x, area.y, area.width, &ui.t("dash.too_small"), Style::default());
        return;
    }
    let tabs = area.height >= 10;
    let activity = if ui.prefs.activity && area.height >= 26 && area.width >= 60 && ui.view != View::Events {
        ui.prefs.activity_height + 2
    } else {
        0
    };
    let tiles = if ui.view == View::Overview && area.height >= 18 { 4 } else { 0 };
    let [top, tab, tile, body, act, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(tabs)),
        Constraint::Length(tiles),
        Constraint::Min(3),
        Constraint::Length(activity),
        Constraint::Length(1),
    ])
    .areas(area);
    status(f, ui, &look, top);
    if tabs {
        views(f, ui, &look, tab);
    }
    if tiles > 0 {
        overview(f, ui, &look, tile);
    }
    // Panels give way in this order: details beside, navigation, details below.
    let w = body.width;
    let nav = ui.prefs.nav && (w >= 110 || (ui.focus == Focus::Nav && w >= 40));
    let nav_w = if nav { ui.prefs.nav_width.min(w / 2) } else { 0 };
    let beside = ui.prefs.details && w - nav_w >= ui.prefs.details_width + 70;
    let below = ui.prefs.details && !beside && body.height >= 14 && w >= 40;
    // Without room for both, the details replace the table while in use.
    let instead = ui.prefs.details && !beside && !below && ui.focus == Focus::Details;
    let [left, mid, right] = Layout::horizontal([
        Constraint::Length(nav_w),
        Constraint::Min(20),
        Constraint::Length(if beside { ui.prefs.details_width } else { 0 }),
    ])
    .areas(body);
    let [main, under] =
        Layout::vertical([Constraint::Min(5), Constraint::Length(if below { (body.height / 3).max(6) } else { 0 })])
            .areas(mid);
    if nav {
        navigation(f, ui, &look, left);
    }
    if instead {
        details(f, ui, &look, main);
    } else {
        table(f, ui, &look, main);
    }
    if beside {
        details(f, ui, &look, right);
    } else if below {
        details(f, ui, &look, under);
    }
    if activity > 0 {
        news(f, ui, &look, act);
    }
    footer(f, ui, &look, foot);
    if ui.modal.is_some() {
        modal(f, ui, &look, area);
    }
}

fn status(f: &mut Frame, ui: &Ui, look: &Look, a: Rect) {
    let t = ui.totals();
    let mut parts: Vec<(String, Tone)> = vec![(format!(" {} ", brand::DISPLAY_NAME), Tone::Strong)];
    let missing = t.live < t.hosts;
    parts.push((
        format!("{} {}/{}", ui.t("dash.view.hosts"), t.live, t.hosts),
        if missing { Tone::Warn } else { Tone::Plain },
    ));
    let open: usize = t.incidents.iter().sum();
    if t.approvals > 0 {
        parts.push((format!("{} {}", ui.t("dash.view.approvals"), t.approvals), Tone::Warn));
    }
    if open > 0 {
        let worst = t.incidents.iter().position(|n| *n > 0).unwrap_or(4);
        parts.push((
            format!("{} {open} (P{worst})", ui.t("dash.view.incidents")),
            if worst < 2 { Tone::Bad } else { Tone::Warn },
        ));
    }
    for (on, k, tone) in [
        (ui.offline, "dash.offline", Tone::Warn),
        (ui.readonly, "dash.readonly", Tone::Warn),
        (ui.hosts.iter().any(|h| h.live() && h.info["paused"] == true), "dash.emergency", Tone::Bad),
        (ui.hosts.iter().any(|h| h.live() && h.info["safe_mode"] == true), "dash.safe_mode", Tone::Bad),
    ] {
        if on {
            parts.push((ui.t(k), tone));
        }
    }
    parts.push((format!("{} {}", ui.t("dash.view.sessions"), t.sessions), Tone::Plain));
    parts.push((
        format!("{} {}", ui.t("dash.running"), t.running),
        if t.running > 0 { Tone::Busy } else { Tone::Plain },
    ));
    let clock = chrono::Local::now().format("%H:%M").to_string();
    let mut x = a.x;
    let end = a.right().saturating_sub(7);
    for (i, (s, tone)) in parts.iter().enumerate() {
        let sep = if i > 1 { look.pick(" · ", " | ") } else { "" };
        let w = text::width(s) as u16 + text::width(sep) as u16;
        if x + w > end {
            break;
        }
        put(f.buffer_mut(), x, a.y, w, sep, look.tone(Tone::Dim));
        put(f.buffer_mut(), x + text::width(sep) as u16, a.y, w, s, look.tone(*tone));
        x += w;
    }
    put(f.buffer_mut(), a.right().saturating_sub(6), a.y, 5, &clock, look.tone(Tone::Dim));
}

fn views(f: &mut Frame, ui: &Ui, look: &Look, a: Rect) {
    let names: Vec<String> = View::ALL.iter().map(|v| ui.t(&format!("dash.view.{}", v.id()))).collect();
    let all: usize = names.iter().map(|n| text::width(n) + 4).sum();
    let mut x = a.x + 1;
    for (i, v) in View::ALL.iter().enumerate() {
        let on = *v == ui.view;
        // Narrow screens name only the current view.
        let s = if all <= usize::from(a.width) || on {
            format!("{} {}", (i + 1) % 10, names[i])
        } else {
            format!("{}", (i + 1) % 10)
        };
        let w = text::width(&s) as u16;
        if x + w > a.right() {
            break;
        }
        put(
            f.buffer_mut(),
            x,
            a.y,
            w,
            &s,
            if on { look.tone(Tone::Strong).add_modifier(Modifier::REVERSED) } else { look.tone(Tone::Dim) },
        );
        x += w + 2;
    }
}

fn overview(f: &mut Frame, ui: &Ui, look: &Look, a: Rect) {
    let t = ui.totals();
    let known = t.live > 0;
    let n = |x: usize| if known { x.to_string() } else { "-".into() };
    let inc = t
        .incidents
        .iter()
        .enumerate()
        .filter(|(_, n)| **n > 0)
        .map(|(i, n)| format!("P{i}:{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let offline = ui.hosts.iter().filter(|h| h.profile.enabled && !h.live()).count();
    let tiles = [
        (
            ui.t("dash.view.hosts"),
            format!("{}/{}", t.live, t.hosts),
            if offline > 0 { format!("{offline} {}", ui.t("dash.unavailable")) } else { String::new() },
            if offline > 0 { Tone::Warn } else { Tone::Good },
        ),
        (
            ui.t("dash.view.sessions"),
            n(t.sessions),
            format!("{} {}", n(t.agents), ui.t("dash.view.agents")),
            Tone::Plain,
        ),
        (
            ui.t("dash.view.tasks"),
            n(t.running),
            format!("{} {}", n(t.queued), ui.t("dash.queued")),
            if t.running > 0 { Tone::Busy } else { Tone::Plain },
        ),
        (
            ui.t("dash.view.approvals"),
            n(t.approvals),
            String::new(),
            if t.approvals > 0 { Tone::Warn } else { Tone::Plain },
        ),
        (
            ui.t("dash.view.incidents"),
            n(t.incidents.iter().sum()),
            inc,
            if t.incidents[0] + t.incidents[1] > 0 { Tone::Bad } else { Tone::Plain },
        ),
        (
            ui.t("dash.view.monitors"),
            n(t.monitors),
            format!("{} {}", n(t.firing), ui.t("dash.alerting")),
            if t.firing > 0 { Tone::Bad } else { Tone::Plain },
        ),
        (ui.t("dash.tokens_today"), if known { amount(t.tokens) } else { "-".into() }, String::new(), Tone::Plain),
    ];
    let count = (usize::from(a.width) / 15).clamp(1, tiles.len());
    let cells = Layout::horizontal(vec![Constraint::Fill(1); count]).split(a);
    for ((name, value, note, tone), r) in tiles.into_iter().zip(cells.iter()) {
        let b = look.block(name, false);
        let i = b.inner(*r);
        b.render(*r, f.buffer_mut());
        put(
            f.buffer_mut(),
            i.x + 1,
            i.y,
            i.width.saturating_sub(1),
            &value,
            look.tone(tone).add_modifier(Modifier::BOLD),
        );
        put(f.buffer_mut(), i.x + 1, i.y + 1, i.width.saturating_sub(1), &note, look.tone(Tone::Dim));
    }
}

fn dot(look: &Look, h: &Host) -> (&'static str, Tone) {
    match (&h.state, h.profile.enabled) {
        (_, false) => (look.pick("○", "o"), Tone::Dim),
        (LinkState::Connected { .. }, _) => (look.pick("●", "*"), Tone::Good),
        (LinkState::Degraded, _) => (look.pick("◐", "~"), Tone::Warn),
        (LinkState::Connecting | LinkState::Authenticating | LinkState::Reconnecting { .. }, _) => {
            (look.pick("◌", "."), Tone::Warn)
        }
        (LinkState::Failed { .. }, _) => (look.pick("✗", "x"), Tone::Bad),
        (LinkState::Disconnected, _) => (look.pick("○", "o"), Tone::Dim),
    }
}

fn with_scope(ui: &Ui, v: &Value, name: String) -> String {
    if !v["auto_approve"].is_object() {
        return name;
    }
    let uses = v["auto_approve"]["uses"].as_u64().unwrap_or(0).to_string();
    format!("{} {name}", ui.lang.tf("auto.badge", &[("uses", &uses)]))
}

fn navigation(f: &mut Frame, ui: &mut Ui, look: &Look, a: Rect) {
    let on = ui.focus == Focus::Nav;
    let b = look.block(ui.t("dash.navigation"), on);
    let i = b.inner(a);
    b.render(a, f.buffer_mut());
    let nav = ui.nav();
    ui.nav_index = ui.nav_index.min(nav.len().saturating_sub(1));
    let from = ui.nav_index.saturating_sub(usize::from(i.height).saturating_sub(1));
    for (n, item) in nav.iter().enumerate().skip(from).take(i.height.into()) {
        let y = i.y + (n - from) as u16;
        let (mark, name, tone, scope) = match item {
            Nav::All => ("".to_string(), ui.t("dash.all_hosts"), Tone::Plain, ui.scope == Scope::All),
            Nav::Favorites => {
                (look.pick("★ ", "* ").into(), ui.t("dash.favorites"), Tone::Plain, ui.scope == Scope::Favorites)
            }
            Nav::Favorite(r) => ("  ".into(), ui.label(r), Tone::Dim, false),
            Nav::Group(g) => ("# ".into(), g.clone(), Tone::Plain, ui.scope == Scope::Group(g.clone())),
            Nav::Host(h) => {
                let h = &ui.hosts[*h];
                let open = ui.nav_open.contains(h.name());
                let (d, t) = dot(look, h);
                (
                    format!("{}{d} ", if open { look.pick("▾", "-") } else { look.pick("▸", "+") }),
                    h.name().into(),
                    t,
                    ui.scope == Scope::Host(h.name().into()),
                )
            }
            Nav::Session(h, id) => {
                let h = &ui.hosts[*h];
                let v = h.get(Kind::Session, id).cloned().unwrap_or(Value::Null);
                let s = rows::state(h, Kind::Session, &v);
                ("    ".into(), with_scope(ui, &v, rows::title(Kind::Session, &v)), rows::tone(&s), false)
            }
        };
        let mut style = look.tone(tone);
        if scope {
            style = style.add_modifier(Modifier::BOLD);
        }
        if n == ui.nav_index && on {
            style = look.selected(true);
        }
        let end = if scope { look.pick(" ◂", " <") } else { "" };
        put(f.buffer_mut(), i.x, y, i.width, &format!("{mark}{name}{end}"), style);
    }
}

fn table(f: &mut Frame, ui: &mut Ui, look: &Look, a: Rect) {
    let mut title = ui.t(&format!("dash.view.{}", ui.view.id()));
    match &ui.scope {
        Scope::All => {}
        Scope::Favorites => title.push_str(&format!(" — {}", ui.t("dash.favorites"))),
        Scope::Group(g) => title.push_str(&format!(" — #{g}")),
        Scope::Host(h) => title.push_str(&format!(" — {h}")),
    }
    title.push_str(&format!(" ({})", ui.lines.len()));
    if ui.view == View::Events {
        title.push_str(&format!(
            " — {}",
            ui.t(if ui.paused {
                "dash.paused"
            } else if ui.follow {
                "dash.following"
            } else {
                "dash.browsing"
            })
        ));
    }
    let b = look.block(title, ui.focus == Focus::Main);
    let mut i = b.inner(a);
    b.render(a, f.buffer_mut());
    if ui.filtering || !ui.filter.buf.is_empty() {
        let s = format!("/{}", ui.filter.buf);
        put(
            f.buffer_mut(),
            i.x,
            i.y,
            i.width,
            &s,
            look.tone(if ui.filter_error.is_empty() { Tone::Busy } else { Tone::Bad }),
        );
        if !ui.filter_error.is_empty() {
            let x = i.x + text::width(&s) as u16 + 2;
            put(f.buffer_mut(), x, i.y, i.right().saturating_sub(x), &ui.filter_error, look.tone(Tone::Bad));
        }
        if ui.filtering {
            let x = i.x + 1 + text::width(&ui.filter.buf[..ui.filter.pos]) as u16;
            f.set_cursor_position((x.min(i.right().saturating_sub(1)), i.y));
        }
        i.y += 1;
        i.height = i.height.saturating_sub(1);
    }
    if i.height < 2 {
        return;
    }
    let cols = rows::columns(ui.view);
    let several = ui.hosts.len() > 1;
    let widths = rows::widths(cols, i.width.saturating_sub(1), several);
    let sort = ui.prefs.sort.get(&ui.view).copied();
    let buf = f.buffer_mut();
    let mut x = i.x + 1;
    for (n, (c, w)) in cols.iter().zip(&widths).enumerate().filter(|(_, (_, w))| **w > 0) {
        let mut s = ui.t(&format!("dash.col.{}", c.key));
        if let Some((k, desc)) = sort.filter(|s| s.0 == n) {
            debug_assert!(k == n);
            s.push_str(if desc { look.pick("▼", "v") } else { look.pick("▲", "^") });
        }
        align(buf, x, i.y, *w, &s, look.tone(Tone::Dim).add_modifier(Modifier::BOLD), c.right);
        x += w + 1;
    }
    i.y += 1;
    i.height -= 1;
    ui.page = i.height.into();
    if ui.lines.is_empty() {
        let k = if !ui.filter.buf.is_empty() {
            "dash.empty.filter"
        } else if !ui.hosts.iter().any(Host::live) && ui.view != View::Hosts {
            if ui.offline { "dash.empty.offline" } else { "dash.empty.connecting" }
        } else {
            match ui.view {
                View::Overview => "dash.empty.overview",
                View::Sessions => "dash.empty.sessions",
                View::Tasks => "dash.empty.tasks",
                View::Monitors => "dash.empty.monitors",
                View::Approvals => "dash.empty.approvals",
                View::Incidents => "dash.empty.incidents",
                _ => "dash.empty.other",
            }
        };
        let problems: Vec<String> = ui
            .hosts
            .iter()
            .filter(|h| !h.live() && !h.error.is_empty())
            .map(|h| format!("{}: {}", h.name(), h.error))
            .collect();
        let t = format!("{}\n\n{}", ui.t(k), problems.join("\n"));
        Paragraph::new(t)
            .wrap(Wrap { trim: true })
            .style(look.tone(Tone::Dim))
            .render(Rect { x: i.x + 1, width: i.width.saturating_sub(2), ..i }, buf);
        return;
    }
    let h: usize = i.height.into();
    if ui.index < ui.offset {
        ui.offset = ui.index;
    } else if ui.index >= ui.offset + h {
        ui.offset = ui.index + 1 - h;
    }
    ui.offset = ui.offset.min(ui.lines.len().saturating_sub(h));
    let tree = ui.view == View::Sessions && ui.prefs.tree;
    for (n, l) in ui.lines.iter().enumerate().skip(ui.offset).take(h) {
        let y = i.y + (n - ui.offset) as u16;
        let host = &ui.hosts[l.host];
        let v = rows::item(&ui.hosts, l);
        let selected = n == ui.index;
        let base = if selected { Some(look.selected(ui.focus == Focus::Main && ui.modal.is_none())) } else { None };
        if let Some(s) = base {
            buf.set_style(Rect { x: i.x, y, width: i.width, height: 1 }, s);
            put(buf, i.x, y, 1, look.pick("▌", ">"), s);
        }
        let mut x = i.x + 1;
        if l.heading {
            let key = (host.name().to_string(), if l.kind == Kind::Host { String::new() } else { l.id.clone() });
            let mark = if ui.collapsed.contains(&key) { look.pick("▸", "+") } else { look.pick("▾", "-") };
            let s = match l.kind {
                Kind::Host => format!("{mark} {}  {}", host.name(), ui.lang_state(&rows::state(host, Kind::Host, &v))),
                _ => format!("{}{mark} {}", "  ".repeat(l.depth.into()), clean(&l.id)),
            };
            put(buf, x, y, i.width - 1, &s, base.unwrap_or(look.tone(Tone::Strong)));
            continue;
        }
        for (c, w) in cols.iter().zip(&widths).filter(|(_, w)| **w > 0) {
            let (mut s, tone) = match c.key {
                "cpu_history" if host.live() => (look.spark(&host.cpu, (*w).into()), Tone::Busy),
                "memory_history" if host.live() => (look.spark(&host.memory, (*w).into()), Tone::Busy),
                k => rows::cell(host, l.kind, &v, k),
            };
            if c.key == "detail" && l.kind == Kind::Event {
                s = told(ui.lang, str(&v, "kind"), &s);
            }
            if c.key == "name" && l.kind == Kind::Session {
                s = with_scope(ui, &v, s);
            }
            if c.key == "name" && tree {
                let kind = if l.kind == Kind::Session {
                    String::new()
                } else {
                    format!("{} ", ui.t(&format!("dash.kind.{}", kind_id(l.kind))))
                };
                s = format!("{}{kind}{s}", "  ".repeat(l.depth.into()));
            } else if c.key == "name" && ui.prefs.favorites.iter().any(|r| r.id == l.id && r.host == host.name()) {
                s = format!("{}{s}", look.pick("★ ", "* "));
            } else if c.key == "state" {
                s = ui.lang_state(&s);
            } else if c.key == "kind" && l.kind != Kind::Event {
                s = ui.lang.word("dash.kind", &s);
            } else if c.key == "activity" || (c.key == "detail" && l.kind == Kind::Session) {
                // A tool keeps its name: it has no text.
                s = ui.lang.word("chat.doing", &s);
            }
            // The row in use is one bar: reversed, a color of a cell would
            // become its background.
            let style = match base {
                Some(row) if ui.focus == Focus::Main && ui.modal.is_none() => {
                    row.add_modifier(look.tone(tone).add_modifier)
                }
                _ => look.tone(tone),
            };
            align(buf, x, y, *w, &s, style, c.right);
            x += w + 1;
        }
    }
    // Where this page is in the whole list.
    if ui.lines.len() > h && i.height > 2 {
        let at = (ui.offset * (h - 1)).div_ceil((ui.lines.len() - h).max(1)).min(h - 1) as u16;
        put(buf, a.right() - 1, i.y + at, 1, look.pick("█", "#"), look.tone(Tone::Dim));
    }
}

fn align(buf: &mut Buffer, x: u16, y: u16, w: u16, s: &str, style: Style, right: bool) {
    let n = text::width(s) as u16;
    let pad = if right { w.saturating_sub(n) } else { 0 };
    put(buf, x + pad, y, w - pad, s, style);
}

impl Ui {
    /// A state in the interface language, with the marks of old data kept.
    pub fn lang_state(&self, s: &str) -> String {
        let (old, s) = s.strip_prefix('~').map_or(("", s), |r| ("~", r));
        let k = format!("dash.state.{s}");
        let t = self.t(&k);
        if t == k { format!("{old}{s}") } else { format!("{old}{t}") }
    }
}

/// Label and value lines about the selected resource.
fn facts(ui: &Ui, r: &Ref) -> Vec<(String, String, Tone)> {
    let Some(h) = ui.host(&r.host) else { return vec![] };
    let mut v = ui.item(r);
    let more = ui.detail.as_ref().filter(|d| d.0 == *r).map(|d| &d.1);
    if let Some(Value::Object(m)) = more {
        for (k, x) in m {
            v[k.as_str()] = x.clone();
        }
    }
    let mut out: Vec<(String, String, Tone)> = vec![];
    let mut add = |k: &str, s: String, t: Tone| {
        if !s.is_empty() && s != "-" && s != "null" {
            out.push((ui.t(&format!("dash.col.{k}")), s, t));
        }
    };
    let cell = |k: &str| rows::cell(h, r.kind, &v, k);
    let raw = |k: &str| match &v[k] {
        Value::String(s) => clean(s),
        Value::Null => String::new(),
        x => x.to_string(),
    };
    let time = |k: &str| {
        v[k].as_str().and_then(healix_core::parse_time).map_or(String::new(), |t| {
            format!("{} ({})", t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S"), age(&v[k]))
        })
    };
    if r.kind != Kind::Host {
        add("name", with_scope(ui, &v, rows::title(r.kind, &v)), Tone::Strong);
    }
    let (s, t) = cell("state");
    if r.kind != Kind::Event {
        add("state", ui.lang_state(&s), t);
    }
    let env = if h.profile.environment.is_empty() {
        String::new()
    } else {
        format!(" [{}]", h.profile.environment.to_uppercase())
    };
    add("host", format!("{}{env}", h.name()), if h.production() { Tone::Bad } else { Tone::Plain });
    match r.kind {
        Kind::Host => {
            for (k, s) in [
                ("transport", h.profile.transport.clone()),
                ("endpoint", clean(&h.profile.endpoint)),
                ("hostname", clean(&h.hello.hostname)),
                ("daemon", h.server.clone()),
                ("version", h.hello.version.clone()),
                ("os", format!("{} {}", h.hello.os, h.hello.arch).trim().into()),
                (
                    "account",
                    format!(
                        "{}{}",
                        clean(&h.hello.user),
                        if h.hello.role == healix_client::Role::Observer {
                            ui.t("dash.observer_mark")
                        } else {
                            String::new()
                        }
                    ),
                ),
                ("model", clean(str(&h.info, "model"))),
                ("groups", h.profile.groups.join(", ")),
                ("description", clean(&h.profile.description)),
                ("latency", cell("latency").0),
                (
                    "synced",
                    h.synced_at.map_or(String::new(), |t| {
                        t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()
                    }),
                ),
            ] {
                add(k, s, Tone::Plain);
            }
            if h.live() {
                add(
                    "started",
                    format!("{} ({})", h.hello.started_at, age(&serde_json::json!(h.hello.started_at))),
                    Tone::Plain,
                );
                for k in ["cpu", "memory", "disk", "own_memory", "database", "running", "clients", "tokens"] {
                    let (s, t) = cell(k);
                    add(k, s, t);
                }
                for row in h.usage.as_array().into_iter().flatten().take(10) {
                    let cost = healix_core::cost::display(&row["cost"], ui.lang);
                    add(
                        "cost",
                        format!("{} · {} · {}", clean(str(row, "day")), clean(str(row, "model")), clean(&cost)),
                        Tone::Plain,
                    );
                }
                for p in h.providers.as_array().into_iter().flatten() {
                    let s = str(p, "state");
                    let line = format!(
                        "{} · {} · {}/{} · {} {}",
                        clean(str(p, "provider")),
                        ui.lang_state(s),
                        p["active"],
                        p["limit"],
                        p["queued"],
                        ui.t("dash.queued")
                    );
                    add("provider", line, if s == "paused" { Tone::Bad } else { Tone::Plain });
                    for m in p["models"].as_array().into_iter().flatten() {
                        let ms = |k: &str| m[k].as_f64().map_or("-".into(), |n| format!("{n:.0} ms"));
                        let e = m["failures"].as_u64().unwrap_or(0);
                        add(
                            "model",
                            format!(
                                "{}: {} {}, {e} {}, {}",
                                clean(str(m, "model")),
                                m["requests"],
                                ui.t("dash.requests"),
                                ui.t("dash.errors"),
                                ms("latency_ms")
                            ),
                            if e > 0 { Tone::Warn } else { Tone::Plain },
                        );
                    }
                }
            }
            if let Some(o) =
                ui.hosts.iter().find(|o| !h.server.is_empty() && o.server == h.server && o.name() != h.name())
            {
                add("detail", ui.lang.tf("dash.same_daemon", &[("host", o.name())]), Tone::Warn);
            }
            add("error", clean(&h.error), Tone::Bad);
        }
        Kind::Session => {
            if v["auto_approve"].is_object() {
                add("detail", ui.lang.auto_scope(&v["auto_approve"]), Tone::Warn);
                add("detail", ui.t("auto.dashboard"), Tone::Warn);
            }
            if h.live() {
                match str(&v, "state") {
                    "waiting_for_approval" => add("detail", ui.t("progress.approval"), Tone::Warn),
                    "waiting_for_input" => add("detail", ui.t("progress.input"), Tone::Warn),
                    _ => {}
                }
                add("activity", ui.lang.activity(&cell("activity").0), Tone::Plain);
                add("detail", ui.lang.attempt_counts(&v), Tone::Plain);
            }
            if v["cost"].is_object() {
                add("cost", healix_core::cost::display(&v["cost"], ui.lang), Tone::Plain);
            }
            add("workspace", raw("workspace"), Tone::Plain);
            add("step", crate::model::step(&v["step"]), Tone::Plain);
            for k in ["profile", "model"] {
                add(k, cell(k).0, Tone::Plain);
            }
            for k in [
                "permission",
                "priority",
                "controller",
                "clients",
                "tasks",
                "tasks_queued",
                "approvals",
                "processes",
                "description",
            ] {
                add(k, raw(k), Tone::Plain);
            }
            if v["context_window"].as_f64().unwrap_or(0.0) > 0.0 {
                add(
                    "context",
                    format!(
                        "{} / {} ({})",
                        amount(v["context_tokens"].as_f64().unwrap_or(0.0)),
                        amount(v["context_window"].as_f64().unwrap_or(0.0)),
                        cell("context").0
                    ),
                    Tone::Plain,
                );
            }
            add(
                "tokens",
                ui.lang.tf(
                    "dash.tokens_io",
                    &[
                        ("in", &amount(v["input_tokens"].as_f64().unwrap_or(0.0))),
                        (
                            "cached",
                            &match v["cached_tokens"].as_f64() {
                                Some(n) if n > 0.0 => ui.lang.tf("dash.tokens_cached", &[("n", &amount(n))]),
                                _ => String::new(),
                            },
                        ),
                        ("out", &amount(v["output_tokens"].as_f64().unwrap_or(0.0))),
                    ],
                ),
                Tone::Plain,
            );
            add("created", time("created_at"), Tone::Plain);
            add("updated", time("updated_at"), Tone::Plain);
            for (id, a) in h.all(Kind::Agent).filter(|(_, a)| a["parent"] == r.id.as_str()) {
                let state = ui.lang.word("dash.state", str(a, "state"));
                add("agent", format!("{} {} {state}", rows::short(id), clean(str(a, "role"))), Tone::Plain);
            }
        }
        Kind::Task => {
            if v["pending_save"] == true {
                add("detail", ui.t("progress.pending_save"), Tone::Warn);
            }
            add("session", cell("session").0, Tone::Plain);
            add("activity", ui.lang.activity(&cell("activity").0), Tone::Plain);
            for k in ["priority", "origin", "duration", "attempt"] {
                add(k, cell(k).0, Tone::Plain);
            }
            for k in ["steps", "recovery"] {
                add(k, raw(k), Tone::Plain);
            }
            add("created", time("created_at"), Tone::Plain);
            add("finished", time("finished_at"), Tone::Plain);
            if let Some(why) = ui.lang.task_limit(str(&v, "limit_kind")) {
                add("error", why, Tone::Warn);
            } else {
                add("error", raw("error"), Tone::Bad);
            }
            // Rows of the list do not have this, only a task that was opened.
            for (field, key) in [("unfinished_steps", "task.left.steps"), ("open_approvals", "task.left.approvals")] {
                if let Some(n) = v[field].as_i64().filter(|n| *n > 0) {
                    add("left", ui.lang.tf(key, &[("n", &n.to_string())]), Tone::Warn);
                }
            }
            add("prompt", raw("prompt"), Tone::Plain);
            add("result", raw("result"), Tone::Plain);
            for t in v["tools"].as_array().into_iter().flatten() {
                add(
                    "tool",
                    format!(
                        "{} {}",
                        clean(str(t, "tool")),
                        clean([str(t, "summary"), str(t, "preview")].concat().lines().next().unwrap_or(""))
                    ),
                    if t["ok"] == false { Tone::Warn } else { Tone::Dim },
                );
            }
        }
        Kind::Agent => {
            add("session", cell("session").0, Tone::Plain);
            add("activity", ui.lang.word("chat.doing", &cell("activity").0), Tone::Plain);
            for k in ["model", "tokens", "duration"] {
                add(k, cell(k).0, Tone::Plain);
            }
            add("prompt", raw("task"), Tone::Plain);
            add("result", raw("result"), Tone::Plain);
        }
        Kind::Monitor | Kind::Schedule => {
            for k in [
                "type",
                "description",
                "target",
                "when",
                "next_run_at",
                "last_run_at",
                "last_event_at",
                "last_error",
                "failures",
                "restarts",
                "runs",
                "cooldown_secs",
                "on_event",
                "remediate",
                "incident_id",
                "expires_at",
            ] {
                add(k, raw(k), if k == "last_error" { Tone::Bad } else { Tone::Plain });
            }
            add("interval", cell("interval").0, Tone::Plain);
            if !h.live() {
                add("detail", ui.t("dash.monitor_unknown"), Tone::Warn);
            }
        }
        Kind::Incident => {
            let (s, t) = cell("severity");
            add("severity", s, t);
            for k in ["service", "owner", "count", "summary", "root_cause", "remediation"] {
                add(k, raw(k), Tone::Plain);
            }
            add("opened", time("opened_at"), Tone::Plain);
            add("updated", time("updated_at"), Tone::Plain);
            for t in v["timeline"].as_array().into_iter().flatten() {
                let at = healix_core::parse_time(str(t, "at"))
                    .map_or(String::new(), |t| t.with_timezone(&chrono::Local).format("%H:%M:%S").to_string());
                add("timeline", format!("{at} {} {}", clean(str(t, "kind")), clean(str(t, "text"))), Tone::Dim);
            }
        }
        Kind::Approval => {
            let (s, t) = cell("risk");
            add("risk", s, t);
            add("session", cell("session").0, Tone::Plain);
            if v["agent_role"].is_string() {
                add("agent", format!("{} · {}", raw("agent_role"), raw("agent_id")), Tone::Strong);
            }
            add("tool", raw("tool"), Tone::Plain);
            add("reason", ui.lang.reason(&raw("reason")), Tone::Plain);
            add("agent_says", clean(str(&v["context"], "why")), Tone::Plain);
            add("requested", time("requested_at"), Tone::Plain);
            add("expires", time("expires_at"), Tone::Plain);
        }
        Kind::Event => {
            for k in ["at", "kind", "session_name", "task", "severity", "text"] {
                add(k, raw(k), Tone::Plain);
            }
        }
        Kind::Workspace => {}
    }
    if r.kind != Kind::Host {
        add("id", r.id.clone(), Tone::Dim);
    }
    if h.fresh != Fresh::Live {
        let k = match h.fresh {
            Fresh::Stale => "dash.data_stale",
            Fresh::Cached => "dash.data_cached",
            _ => "dash.data_unknown",
        };
        out.insert(0, (String::new(), ui.t(k), Tone::Warn));
    }
    out
}

fn details(f: &mut Frame, ui: &mut Ui, look: &Look, a: Rect) {
    let b = look.block(ui.t("dash.details"), ui.focus == Focus::Details);
    let i = b.inner(a);
    b.render(a, f.buffer_mut());
    let Some(r) = ui.selection() else { return };
    let list = facts(ui, &r);
    let w = list.iter().map(|x| text::width(&x.0)).max().unwrap_or(0).min(usize::from(i.width) / 3);
    let mut rows: Vec<Text> = vec![];
    let room = usize::from(i.width).saturating_sub(w + 1).max(8);
    for (k, v, t) in list {
        for (n, part) in wrap(&v, room).into_iter().take(12).enumerate() {
            let label = if n == 0 { text::pad(&text::fit(&k, w), w) } else { " ".repeat(w) };
            rows.push(Text::from(vec![
                Span::styled(format!("{label} "), look.tone(Tone::Dim)),
                Span::styled(part, look.tone(t)),
            ]));
        }
    }
    ui.details_scroll = ui.details_scroll.min((rows.len() as u16).saturating_sub(i.height));
    Paragraph::new(rows).scroll((ui.details_scroll, 0)).render(i, f.buffer_mut());
}

/// Break into rows of at most `width` columns, also within wide text.
fn wrap(s: &str, width: usize) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut out = vec![];
    for line in s.lines() {
        let mut row = String::new();
        let mut w = 0;
        for word in line.split_word_bounds() {
            let n = text::width(word);
            if w + n > width && w > 0 {
                out.push(std::mem::take(&mut row));
                w = 0;
                if word.trim().is_empty() {
                    continue;
                }
            }
            if n <= width {
                row.push_str(word);
                w += n;
                continue;
            }
            for g in word.graphemes(true) {
                let n = text::width(g);
                if w + n > width {
                    out.push(std::mem::take(&mut row));
                    w = 0;
                }
                row.push_str(g);
                w += n;
            }
        }
        out.push(row);
    }
    if out.is_empty() { vec![String::new()] } else { out }
}

/// The line about an event, with the state at its end in the person's words.
fn told(lang: healix_core::Lang, kind: &str, text: &str) -> String {
    let of_a_state = ["task.", "session.", "agent."].iter().any(|k| kind.starts_with(k));
    match text.rsplit_once(": ").filter(|_| of_a_state) {
        Some((name, state)) => format!("{name}: {}", lang.word("dash.state", state)),
        None => text.to_string(),
    }
}

/// Latest events of the chosen hosts.
fn news(f: &mut Frame, ui: &Ui, look: &Look, a: Rect) {
    let b = look.block(ui.t("dash.activity"), false);
    let i = b.inner(a);
    b.render(a, f.buffer_mut());
    let quiet = |k: &str| {
        matches!(
            k,
            "session.updated"
                | "task.progress"
                | "client.control"
                | "agent.updated"
                | "steps.changed"
                | "monitor.updated"
                | "schedule.updated"
        )
    };
    let n = usize::from(i.height);
    let mut last: Vec<(&Host, &Row)> = ui
        .hosts
        .iter()
        .flat_map(|h| h.events.iter().rev().filter(|e| !quiet(&e.kind)).take(n).map(move |e| (h, e)))
        .collect();
    last.sort_by(|a, b| b.1.at.cmp(&a.1.at));
    last.truncate(n);
    for (y, (h, e)) in last.into_iter().rev().enumerate() {
        let at = healix_core::parse_time(&e.at)
            .map_or(String::new(), |t| t.with_timezone(&chrono::Local).format("%H:%M:%S").to_string());
        let who = if e.session.is_empty() {
            h.name().to_string()
        } else {
            format!("{}/{}", h.name(), rows::session_name(h, &e.session))
        };
        let line = told(ui.lang, &e.kind, &e.text);
        let s = format!("{at} {}  {}  {line}", text::pad(&text::fit(&who, 24), 24), e.kind);
        let bad = e.kind.ends_with(".failed") || e.severity == "P0" || e.severity == "P1";
        put(
            f.buffer_mut(),
            i.x + 1,
            i.y + y as u16,
            i.width.saturating_sub(1),
            &s,
            look.tone(if bad { Tone::Bad } else { Tone::Dim }),
        );
    }
}

fn footer(f: &mut Frame, ui: &Ui, look: &Look, a: Rect) {
    if let Some(t) = ui.toasts.back() {
        put(f.buffer_mut(), a.x + 1, a.y, a.width - 1, &t.text, look.tone(if t.bad { Tone::Bad } else { Tone::Good }));
        return;
    }
    if ui.keys.pending.is_some() {
        put(f.buffer_mut(), a.x + 1, a.y, a.width - 1, &ui.t("dash.chord"), look.tone(Tone::Warn));
        return;
    }
    if ui.filtering {
        put(f.buffer_mut(), a.x + 1, a.y, a.width - 1, &ui.t("dash.filter_help"), look.tone(Tone::Dim));
        return;
    }
    use Action::*;
    let mut list = vec![Open];
    list.extend_from_slice(match ui.view {
        View::Overview => &[SubmitTask, NewSession],
        View::Hosts | View::Resources => &[AddRemote, Reconnect, Logs],
        View::Sessions => &[AttachReadonly, NewSession, SubmitTask, Pause, Stop, Tree],
        View::Tasks => &[SubmitTask, Logs, Pause, Stop],
        View::Monitors => &[Pause, Logs],
        View::Incidents => &[Acknowledge],
        View::Approvals => &[],
        View::Events => &[Pause],
        View::Agents => &[Stop],
    });
    list.extend([Search, Palette, Help, Quit]);
    let mut x = a.x + 1;
    for k in list {
        let key = ui.keys.name(k);
        if key.is_empty() {
            continue;
        }
        let name = ui.t(&format!("dash.short.{}", k.id()));
        let w = (text::width(key) + text::width(&name) + 1) as u16;
        if x + w > a.right() {
            break;
        }
        let off = ui.refusal(k).is_some();
        put(f.buffer_mut(), x, a.y, w, key, look.tone(if off { Tone::Dim } else { Tone::Strong }));
        put(f.buffer_mut(), x + text::width(key) as u16 + 1, a.y, w, &name, look.tone(Tone::Dim));
        x += w + 2;
    }
}

fn centered(a: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(a.width), h.min(a.height));
    Rect { x: a.x + (a.width - w) / 2, y: a.y + (a.height - h) / 2, width: w, height: h }
}

fn modal(f: &mut Frame, ui: &mut Ui, look: &Look, area: Rect) {
    let chosen = ui.chosen();
    let color = |t| look.tone(t);
    let Some(mut m) = ui.modal.take() else { return };
    let open = |f: &mut Frame, title: String, w: u16, h: u16| {
        let r = centered(area, w, h);
        Clear.render(r, f.buffer_mut());
        // Between the corners, with a blank on each side.
        let title = text::fit(&title, usize::from(r.width.saturating_sub(4)));
        let b = look.block(title, true);
        let i = b.inner(r);
        b.render(r, f.buffer_mut());
        Rect { x: i.x + 1, width: i.width.saturating_sub(2), ..i }
    };
    let on = |yes: bool| if yes { look.selected(true) } else { Style::default() };
    match &mut m {
        Modal::Help { scroll } => {
            let i = open(f, ui.t("dash.action.help"), 84, area.height.saturating_sub(2));
            let mut rows: Vec<Text> = vec![];
            for a in Action::ALL {
                let keys = ui.keys.all_names(*a);
                let name = ui.t(&format!("dash.action.{}", a.id()));
                rows.push(Text::from(vec![
                    Span::styled(
                        text::pad(
                            &if keys.is_empty() { format!("{} …", ui.keys.name(Action::Palette)) } else { keys },
                            18,
                        ),
                        color(Tone::Busy),
                    ),
                    Span::raw(name),
                ]));
            }
            rows.push(Text::default());
            for l in ui.t("dash.help").lines() {
                rows.extend(wrap(l, i.width.into()).into_iter().map(Text::from));
            }
            *scroll = (*scroll).min((rows.len() as u16).saturating_sub(i.height));
            Paragraph::new(rows).scroll((*scroll, 0)).render(i, f.buffer_mut());
        }
        Modal::Text { title, body, scroll, .. } => {
            let i = open(f, title.clone(), area.width.saturating_sub(4), area.height.saturating_sub(2));
            let n = body.lines().count() as u16;
            *scroll = (*scroll).min(n.saturating_sub(i.height.min(n)));
            for (y, l) in body.lines().skip((*scroll).into()).take(i.height.into()).enumerate() {
                put(f.buffer_mut(), i.x, i.y + y as u16, i.width, l, Style::default());
            }
        }
        Modal::Choose { title, input, index, .. } => {
            let i =
                open(f, title.clone(), 76, (chosen.len() as u16 + 4).clamp(6, area.height.saturating_sub(4).max(6)));
            put(f.buffer_mut(), i.x, i.y, i.width, &format!("› {}", input.buf), color(Tone::Busy));
            f.set_cursor_position((i.x + 2 + text::width(&input.buf[..input.pos]) as u16, i.y));
            *index = (*index).min(chosen.len().saturating_sub(1));
            let h = usize::from(i.height.saturating_sub(1));
            let from = index.saturating_sub(h.saturating_sub(1));
            for (n, s) in chosen.iter().enumerate().skip(from).take(h) {
                put(f.buffer_mut(), i.x, i.y + 1 + (n - from) as u16, i.width, &clean(s), on(n == *index));
            }
        }
        Modal::Controlled { target, by, choice } => {
            let i = open(f, ui.label(target), 66, 9);
            put(f.buffer_mut(), i.x, i.y, i.width, &ui.lang.tf("dash.controlled", &[("name", by)]), color(Tone::Warn));
            for (n, k) in ["dash.watch", "dash.follow", "dash.take_over", "dash.cancel"].iter().enumerate() {
                put(f.buffer_mut(), i.x + 2, i.y + 2 + n as u16, i.width - 2, &ui.t(k), on(n == *choice));
            }
        }
        Modal::Confirm { title, lines, word, input, yes, scroll, read, .. } => {
            let width = usize::from(area.width.min(74).saturating_sub(6)).max(1);
            // What others wrote keeps its line on every row, so that it never looks like words of ours.
            let quoted = |l: &str| {
                let bar = look.pick("│ ", "| ");
                let part = |l: &str| wrap(&clean(l), width.saturating_sub(2).max(1));
                l.lines().flat_map(part).map(|l| Text::from(format!("{bar}{l}"))).collect::<Vec<_>>()
            };
            let rows: Vec<Text> = lines
                .iter()
                .flat_map(|l| match l.strip_prefix(crate::app::QUOTE) {
                    Some(l) => quoted(l),
                    None => wrap(&clean(l), width).into_iter().map(Text::from).collect(),
                })
                .collect();
            let total = rows.len();
            let count = u16::try_from(rows.len()).unwrap_or(u16::MAX);
            let i = open(f, format!("{title}?"), 74, count.saturating_add(6));
            let height = i.height.saturating_sub(2);
            *scroll = (*scroll).min(count.saturating_sub(height));
            if let Some(r) = read
                && !r.shown(width, usize::from(*scroll), usize::from(height), total)
            {
                *scroll = 0;
                r.shown(width, 0, usize::from(height), total);
            }
            Paragraph::new(rows).scroll((*scroll, 0)).render(Rect { height, ..i }, f.buffer_mut());
            let more = total > usize::from(height) + usize::from(*scroll);
            if let Some(s) = rest(ui, look, more, read.as_ref().is_none_or(Read::all)) {
                put(f.buffer_mut(), i.x, i.y + height, i.width, &s, color(Tone::Warn));
            }
            let y = i.y + height + 1;
            match word {
                Some(w) => typed(f, ui, look, i, y, w, input),
                None => {
                    let no = ui.t("dash.cancel");
                    put(f.buffer_mut(), i.x, y, i.width, &format!(" {no} "), on(!*yes));
                    let x = i.x + text::width(&no) as u16 + 4;
                    put(f.buffer_mut(), x, y, i.right().saturating_sub(x), &format!(" {title} "), on(*yes));
                }
            }
        }
        Modal::Review { target, detail, choice, word, input, closed, scroll, read } => {
            let i = open(f, ui.t("dash.action.review"), 100, area.height.saturating_sub(2));
            let mut rows: Vec<Text> = vec![];
            for (k, v, t) in review(ui, target, detail) {
                for (n, part) in wrap(&v, usize::from(i.width).saturating_sub(17).max(10)).into_iter().enumerate() {
                    rows.push(Text::from(vec![
                        Span::styled(text::pad(if n == 0 { &k } else { "" }, 16), color(Tone::Dim)),
                        Span::raw(" "),
                        Span::styled(part, color(t)),
                    ]));
                }
            }
            let approves = crate::app::approves(*choice);
            let need = if word.is_some() && approves { 4 } else { 2 };
            let body = Rect { height: i.height.saturating_sub(need), ..i };
            let (total, height) = (rows.len(), usize::from(body.height));
            *scroll = (*scroll).min(u16::try_from(total.saturating_sub(height)).unwrap_or(u16::MAX));
            if !read.shown(i.width.into(), usize::from(*scroll), height, total) {
                *scroll = 0;
                read.shown(i.width.into(), 0, height, total);
            }
            let more = total > height + usize::from(*scroll);
            Paragraph::new(rows).scroll((*scroll, 0)).render(body, f.buffer_mut());
            let mut y = body.bottom();
            if let Some(s) = rest(ui, look, more, read.all()) {
                put(f.buffer_mut(), i.x, y, i.width, &s, color(Tone::Warn));
            }
            y += 1;
            if let Some(why) = closed {
                put(
                    f.buffer_mut(),
                    i.x,
                    y,
                    i.width,
                    &ui.lang.tf("dash.review_closed", &[("status", why)]),
                    color(Tone::Bad),
                );
            } else if ui.readonly {
                put(f.buffer_mut(), i.x, y, i.width, &ui.t("dash.readonly_refusal"), color(Tone::Warn));
            } else {
                let mut x = i.x;
                let all = ["dash.later", "dash.approve_once", "dash.deny", "dash.approve_work"];
                let shown = if crate::app::for_this_work(detail).is_some() { 4 } else { 3 };
                for (n, k) in all.iter().take(shown).enumerate() {
                    let s = format!(" {} ", ui.t(k));
                    put(f.buffer_mut(), x, y, i.right().saturating_sub(x), &s, on(n == *choice));
                    x += text::width(&s) as u16 + 2;
                }
                if let Some(w) = word.as_ref().filter(|_| approves) {
                    typed(f, ui, look, i, y + 1, w, input);
                }
            }
        }
        Modal::Form { title, fields, index, error, .. } => {
            let i = open(f, title.clone(), 86, fields.len() as u16 + 7);
            let w = fields.iter().map(|x| text::width(&ui.t(&format!("dash.field.{}", x.key)))).max().unwrap_or(0);
            for (n, x) in fields.iter().enumerate() {
                let y = i.y + n as u16 + u16::from(n > 0 && fields[0].key == "prompt") * 2;
                put(
                    f.buffer_mut(),
                    i.x,
                    y,
                    w as u16,
                    &ui.t(&format!("dash.field.{}", x.key)),
                    color(if n == *index { Tone::Strong } else { Tone::Dim }),
                );
                let left = i.x + w as u16 + 2;
                let room = i.right().saturating_sub(left);
                if !x.choices.is_empty() {
                    let v = if x.value.buf.is_empty() { ui.t("dash.hint.default") } else { x.value.buf.clone() };
                    put(
                        f.buffer_mut(),
                        left,
                        y,
                        room,
                        &format!("{} {v} {}", look.pick("◂", "<"), look.pick("▸", ">")),
                        on(n == *index),
                    );
                    continue;
                }
                if x.value.buf.is_empty() {
                    put(f.buffer_mut(), left, y, room, &x.hint, color(Tone::Dim));
                }
                // The visible rows of the field follow the cursor.
                let height = if x.key == "prompt" { 3 } else { 1 };
                let before = wrap(&x.value.buf[..x.value.pos], room.saturating_sub(1).max(1).into());
                let rows = wrap(&x.value.buf, room.saturating_sub(1).max(1).into());
                let line = before.len() - 1 + usize::from(x.value.buf[..x.value.pos].ends_with('\n'));
                let from = line.saturating_sub(height - 1);
                for (k, r) in rows.iter().skip(from).take(height).enumerate() {
                    put(f.buffer_mut(), left, y + k as u16, room, r, Style::default());
                }
                if n == *index {
                    let col = if x.value.buf[..x.value.pos].ends_with('\n') {
                        0
                    } else {
                        text::width(before.last().map_or("", |s| s))
                    };
                    f.set_cursor_position((left + (col as u16).min(room.saturating_sub(1)), y + (line - from) as u16));
                }
            }
            let y = i.bottom().saturating_sub(1);
            if error.is_empty() {
                put(f.buffer_mut(), i.x, y, i.width, &ui.t("dash.form.keys"), color(Tone::Dim));
            } else {
                put(f.buffer_mut(), i.x, y, i.width, error, color(Tone::Bad));
            }
        }
    }
    ui.modal = Some(m);
}

fn typed(f: &mut Frame, ui: &Ui, look: &Look, i: Rect, y: u16, word: &str, input: &crate::editor::Editor) {
    let s = ui.lang.tf("dash.type_name", &[("name", word)]);
    put(f.buffer_mut(), i.x, y, i.width, &s, look.tone(Tone::Warn));
    put(f.buffer_mut(), i.x, y + 1, i.width, &format!("› {}", input.buf), Style::default());
    f.set_cursor_position((i.x + 2 + text::width(&input.buf[..input.pos]) as u16, y + 1));
}

/// Everything a person needs to judge a request, from the owning daemon.
fn review(ui: &Ui, r: &Ref, v: &Value) -> Vec<(String, String, Tone)> {
    let Some(h) = ui.host(&r.host) else { return vec![] };
    let c = &v["context"];
    let s = |v: &Value, k: &str| match &v[k] {
        Value::Null => String::new(),
        Value::String(s) => text::strip_ansi(s).replace(|c: char| c.is_control() && c != '\n', " "),
        x => x.to_string(),
    };
    let env = if h.profile.environment.is_empty() { "-".into() } else { h.profile.environment.to_uppercase() };
    let mut out = vec![];
    let mut add = |k: &str, s: String, t: Tone| {
        if !s.is_empty() {
            out.push((ui.t(&format!("dash.col.{k}")), s, t));
        }
    };
    add("host", format!("{}  {}  {}", h.name(), h.hello.hostname, h.profile.endpoint), Tone::Strong);
    add("environment", env, if h.production() { Tone::Bad } else { Tone::Plain });
    add("daemon", h.server.clone(), Tone::Plain);
    add("session", s(v, "session_name"), Tone::Plain);
    add("workspace", s(c, "workspace"), Tone::Plain);
    add(
        "account",
        format!(
            "{}{}",
            s(c, "user"),
            if c["privileged"] == true { format!(" — {}", ui.t("dash.privileged")) } else { String::new() }
        ),
        if c["privileged"] == true { Tone::Bad } else { Tone::Plain },
    );
    add("tool", s(v, "tool"), Tone::Plain);
    if v["agent_role"].is_string() {
        add("agent", format!("{} · {}", s(v, "agent_role"), s(v, "agent_id")), Tone::Strong);
    }
    add("operation", s(c, "summary"), Tone::Strong);
    add("risk", s(v, "risk"), rows::cell(h, Kind::Approval, v, "risk").1);
    for k in ["reason", "impact", "validation", "rollback", "kubernetes_context"] {
        let text = if v[k].is_null() { s(c, k) } else { s(v, k) };
        add(k, if k == "reason" { ui.lang.reason(&text) } else { text }, Tone::Plain);
    }
    add("agent_says", s(c, "why"), Tone::Plain);
    // It can be approved for the whole work here too.
    if c["loads"] == true && crate::app::for_this_work(v).is_some() {
        add("files", ui.t("grant.loads"), Tone::Warn);
    }
    let args = match &v["args"] {
        Value::String(a) => serde_json::from_str::<Value>(a).unwrap_or_else(|_| v["args"].clone()),
        a => a.clone(),
    };
    if !args.is_null() {
        add("arguments", serde_json::to_string_pretty(&args).unwrap_or_default(), Tone::Plain);
    }
    for (k, f) in [("requested", "requested_at"), ("expires", "expires_at")] {
        add(k, format!("{} ({})", s(v, f), age(&v[f])), Tone::Plain);
    }
    add("id", r.id.clone(), Tone::Dim);
    out
}

/// What a person still has to look at in a dialog.
fn rest(ui: &Ui, look: &Look, more: bool, all: bool) -> Option<String> {
    match (more, all) {
        (true, _) => {
            let hint = ui.t(if all { "dash.more_below" } else { "dash.read_on" });
            Some(format!("{} {hint}", look.pick("▼ …", "v ...")))
        }
        (false, false) => Some(ui.t("dash.read_all").to_string()),
        (false, true) => None,
    }
}
