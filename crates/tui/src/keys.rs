//! Actions and the keys that trigger them.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use healix_core::i18n::{self, Said};
use std::collections::{BTreeMap, HashMap};

macro_rules! actions {
    ($($variant:ident $id:literal [$($key:literal),*];)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Action { $($variant),* }
        impl Action {
            pub const ALL: &[Action] = &[$(Action::$variant),*];
            pub fn id(self) -> &'static str {
                match self { $(Action::$variant => $id),* }
            }
            fn defaults(self) -> &'static [&'static str] {
                match self { $(Action::$variant => &[$($key),*]),* }
            }
        }
    };
}
actions! {
    Up "up" ["up", "k"];
    Down "down" ["down", "j"];
    Left "left" ["left", "h"];
    Right "right" ["right", "l"];
    PageUp "page_up" ["pageup", "ctrl+u"];
    PageDown "page_down" ["pagedown", "ctrl+d"];
    First "first" ["home", "g"];
    Last "last" ["end", "shift+g"];
    Open "open" ["enter"];
    Back "back" ["esc"];
    NextPanel "next_panel" ["tab"];
    PreviousPanel "previous_panel" ["shift+tab"];
    Details "details" ["space"];
    Navigation "navigation" ["\\"];
    ActivityPanel "activity" ["shift+e"];
    Grow "grow" [">"];
    Shrink "shrink" ["<"];
    Overview "overview" ["1"];
    Hosts "hosts" ["2"];
    Sessions "sessions" ["3"];
    Tasks "tasks" ["4"];
    Monitors "monitors" ["5"];
    Incidents "incidents" ["6"];
    Approvals "approvals" ["7"];
    Events "events" ["8"];
    Resources "resources" ["9"];
    Agents "agents" ["0"];
    Search "search" ["/"];
    Palette "palette" ["ctrl+p", ":"];
    Filters "filters" ["f"];
    Sort "sort" ["s"];
    SortReverse "sort_reverse" ["shift+s"];
    Tree "tree" ["t"];
    Refresh "refresh" ["r"];
    Help "help" ["?", "f1"];
    Quit "quit" ["q", "ctrl+c"];
    Switcher "switcher" ["ctrl+b s", "ctrl+s"];
    NextSession "next_session" ["ctrl+b n"];
    PreviousSession "previous_session" ["ctrl+b p"];
    Attach "attach" [];
    AttachReadonly "attach_readonly" ["o"];
    AttachFollow "attach_follow" ["shift+o"];
    NewSession "new_session" ["n"];
    SubmitTask "submit_task" ["b"];
    Pause "pause" ["p"];
    Stop "stop" ["x"];
    Restart "restart" [];
    Rename "rename" [];
    Fork "fork" [];
    Handoff "handoff" [];
    Archive "archive" [];
    Restore "restore" [];
    Delete "delete" [];
    Retry "retry" [];
    Priority "priority" [];
    Logs "logs" ["shift+l"];
    Acknowledge "acknowledge" ["shift+a"];
    Resolve "resolve" [];
    Review "review" [];
    Grants "grants" ["ctrl+g"];
    RunNow "run_now" [];
    Enable "enable" [];
    Disable "disable" [];
    NewMonitor "new_monitor" [];
    Favorite "favorite" ["*"];
    CopyReference "copy_reference" ["y"];
    Export "export" [];
    Older "older" [];
    AddRemote "add_remote" ["a"];
    Reconnect "reconnect" ["shift+r"];
    Disconnect "disconnect" [];
    Test "test" [];
    RemoveHost "remove_host" [];
}

type Key = (KeyCode, KeyModifiers);

/// The key that a letter of the Korean two-set layout is on.
pub fn latin(c: char) -> Option<char> {
    const PLACES: [(&str, &str); 2] = [
        ("ㅂㅈㄷㄱㅅㅛㅕㅑㅐㅔㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡ", "qwertyuiopasdfghjklzxcvbnm"),
        ("ㅃㅉㄸㄲㅆㅒㅖ", "QWERTOP"),
    ];
    PLACES.iter().find_map(|(korean, keys)| korean.chars().zip(keys.chars()).find(|p| p.0 == c).map(|p| p.1))
}

/// A key as on a Latin layout, for commands of one letter. Not for text.
pub fn code(k: &KeyEvent) -> KeyCode {
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    match k.code {
        KeyCode::Char(c) => KeyCode::Char(match latin(c) {
            Some(l) if shift => l.to_ascii_uppercase(),
            l => l.unwrap_or(c),
        }),
        c => c,
    }
}

/// Letters carry their case, so Shift is dropped for them.
fn normal(code: KeyCode, m: KeyModifiers) -> Key {
    let m = m & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
    match code {
        KeyCode::BackTab => (KeyCode::BackTab, KeyModifiers::NONE),
        KeyCode::Char(c) if m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) => {
            (KeyCode::Char(c.to_ascii_lowercase()), KeyModifiers::CONTROL)
        }
        // AltGr arrives as Ctrl+Alt and only produces the character.
        KeyCode::Char(c) if m.contains(KeyModifiers::CONTROL) => (KeyCode::Char(c), KeyModifiers::NONE),
        KeyCode::Char(c) => (KeyCode::Char(c), m - KeyModifiers::SHIFT),
        c => (c, m),
    }
}

fn parse(s: &str) -> Option<Key> {
    let mut m = KeyModifiers::NONE;
    let mut rest = s;
    loop {
        let (mark, tail) = match rest.split_once('+') {
            Some((a, b)) if !b.is_empty() => (a, b),
            _ => break,
        };
        m |= match mark {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return None,
        };
        rest = tail;
    }
    let code = match rest {
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "space" => KeyCode::Char(' '),
        "delete" => KeyCode::Delete,
        "insert" => KeyCode::Insert,
        "backspace" => KeyCode::Backspace,
        "tab" if m.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        _ => {
            let mut c = rest.chars();
            match (c.next(), c.as_str()) {
                (Some(x), "") if m.contains(KeyModifiers::SHIFT) => KeyCode::Char(x.to_ascii_uppercase()),
                (Some(x), "") => KeyCode::Char(x),
                (Some('f'), n) => KeyCode::F(n.parse().ok()?),
                _ => return None,
            }
        }
    };
    Some(normal(code, m))
}

#[derive(Debug)]
pub enum Hit {
    Action(Action),
    /// First key of a chord.
    Pending,
    None,
}

pub struct Keys {
    single: HashMap<Key, Action>,
    chords: HashMap<(Key, Key), Action>,
    /// First key of a chord that was pressed.
    pub pending: Option<Key>,
    names: BTreeMap<&'static str, Vec<String>>,
}

impl Keys {
    /// The defaults, changed by the configuration. Returns what could not be used.
    pub fn new(custom: &BTreeMap<String, Vec<String>>) -> (Self, Vec<String>) {
        let mut k = Self { single: HashMap::new(), chords: HashMap::new(), pending: None, names: BTreeMap::new() };
        let mut problems = vec![];
        for id in custom.keys() {
            if !Action::ALL.iter().any(|a| a.id() == id) {
                problems.push(said(Said::new("dash.keys.no_action").with("id", format!("{id:?}"))));
            }
        }
        for own in [false, true] {
            // Own bindings come last and win over defaults of other actions.
            for &a in Action::ALL.iter().filter(|a| custom.contains_key(a.id()) == own) {
                let keys =
                    custom.get(a.id()).cloned().unwrap_or_else(|| a.defaults().iter().map(|s| s.to_string()).collect());
                for s in &keys {
                    let ok = match s.split_once(' ') {
                        Some((x, y)) => parse(x).zip(parse(y)).map(|c| {
                            k.chords.insert(c, a);
                        }),
                        None => parse(s).map(|x| {
                            k.single.insert(x, a);
                        }),
                    };
                    if ok.is_none() {
                        problems.push(said(Said::new("dash.keys.cannot_read").with("key", format!("{s:?}"))));
                    }
                }
                k.names.insert(a.id(), keys);
            }
        }
        (k, problems)
    }

    pub fn hit(&mut self, e: KeyEvent) -> Hit {
        // The letter itself, if somebody has given it a meaning, or its place.
        let (key, place) = (normal(e.code, e.modifiers), normal(code(&e), e.modifiers));
        if let Some(first) = self.pending.take() {
            let action = self.chords.get(&(first, key)).or_else(|| self.chords.get(&(first, place)));
            return action.map_or(Hit::None, |a| Hit::Action(*a));
        }
        let known = |k: &Key| self.single.contains_key(k) || self.chords.keys().any(|(a, _)| a == k);
        let key = if known(&key) { key } else { place };
        if let Some(a) = self.single.get(&key) {
            return Hit::Action(*a);
        }
        if self.chords.keys().any(|(a, _)| *a == key) {
            self.pending = Some(key);
            return Hit::Pending;
        }
        Hit::None
    }

    /// The first key of an action, for hints.
    pub fn name(&self, a: Action) -> &str {
        self.names.get(a.id()).and_then(|v| v.first()).map_or("", |s| s)
    }
    pub fn all_names(&self, a: Action) -> String {
        self.names.get(a.id()).map(|v| v.join(", ")).unwrap_or_default()
    }
}

/// A problem in the person's words.
fn said(s: Said) -> String {
    s.text(i18n::screen())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_custom_keys() {
        let (mut k, p) = Keys::new(&BTreeMap::new());
        assert!(p.is_empty(), "{p:?}");
        let hit = |k: &mut Keys, c, m| match k.hit(KeyEvent::new(c, m)) {
            Hit::Action(a) => Some(a),
            _ => None,
        };
        // Terminals differ in whether they report Shift with a capital letter.
        assert_eq!(hit(&mut k, KeyCode::Char('R'), KeyModifiers::NONE), Some(Action::Reconnect));
        assert_eq!(hit(&mut k, KeyCode::Char('R'), KeyModifiers::SHIFT), Some(Action::Reconnect));
        assert_eq!(hit(&mut k, KeyCode::BackTab, KeyModifiers::SHIFT), Some(Action::PreviousPanel));
        assert_eq!(hit(&mut k, KeyCode::Char('?'), KeyModifiers::SHIFT), Some(Action::Help));
        assert_eq!(hit(&mut k, KeyCode::Char('b'), KeyModifiers::CONTROL), None);
        assert!(k.pending.is_some());
        assert_eq!(hit(&mut k, KeyCode::Char('s'), KeyModifiers::NONE), Some(Action::Switcher));
        let c = BTreeMap::from([
            ("quit".into(), vec!["ctrl+q".into()]),
            ("nope".into(), vec![]),
            ("help".into(), vec!["hyper+x".into()]),
        ]);
        let (mut k, p) = Keys::new(&c);
        assert_eq!(p.len(), 2);
        assert_eq!(hit(&mut k, KeyCode::Char('q'), KeyModifiers::NONE), None);
        assert_eq!(hit(&mut k, KeyCode::Char('q'), KeyModifiers::CONTROL), Some(Action::Quit));
    }

    #[test]
    fn a_korean_layout_has_the_same_keys() {
        let hit = |k: &mut Keys, c, m| match k.hit(KeyEvent::new(KeyCode::Char(c), m)) {
            Hit::Action(a) => Some(a),
            _ => None,
        };
        const N: KeyModifiers = KeyModifiers::NONE;
        let (mut k, _) = Keys::new(&BTreeMap::new());
        for (korean, key) in "ㅂㅓㅏㅗㅣㅎㅌㅠㄲ".chars().zip("qjkhlgxbR".chars()) {
            let a = hit(&mut k, korean, N);
            assert!(a.is_some() && a == hit(&mut k, key, N), "{korean} {key}");
        }
        // A terminal that tells of Shift, and the second key of a chord.
        assert_eq!(hit(&mut k, 'ㅁ', KeyModifiers::SHIFT), Some(Action::Acknowledge));
        assert_eq!(hit(&mut k, 'b', KeyModifiers::CONTROL), None);
        assert_eq!(hit(&mut k, 'ㄴ', N), Some(Action::Switcher));
        // What the input method made one syllable of was no command.
        assert_eq!(hit(&mut k, '바', N), None);
        // Own keys win, and a letter without a key stays without.
        let own = BTreeMap::from([("help".into(), vec!["ㅂ".into()]), ("stop".into(), vec!["ctrl+x".into()])]);
        let (mut k, p) = Keys::new(&own);
        assert!(p.is_empty());
        assert_eq!((hit(&mut k, 'ㅂ', N), hit(&mut k, 'q', N)), (Some(Action::Help), Some(Action::Quit)));
        assert_eq!(hit(&mut k, 'ㅌ', N), None);
        let all: String = "qwertyuiopasdfghjklzxcvbnmQWERTOP".into();
        let from: String = ('ㄱ'..='ㅣ').filter_map(latin).collect();
        assert!(all.chars().all(|c| from.matches(c).count() == 1), "{from}");
    }

    #[test]
    fn no_default_key_is_used_twice() {
        let mut seen = HashMap::new();
        for a in Action::ALL {
            for d in a.defaults() {
                assert_eq!(seen.insert(*d, a.id()), None, "{d}");
            }
        }
    }
}
