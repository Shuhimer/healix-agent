//! Keys of the terminal. On Windows a pasted text arrives as single keys, with
//! Enter for every line, which would send each of them.
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use healix_platform::sys::KeyTerminal;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Nobody types this fast, and no held key repeats this fast.
const GAP: Duration = Duration::from_millis(12);
/// So many characters without such a gap are no typing. More of them may take
/// a moment to come on a busy machine.
const FAST: usize = 4;
const PASTING: Duration = Duration::from_millis(50);
/// Longest silence inside a paste whose end the terminal will mark.
const MARKED: Duration = Duration::from_millis(500);
const START: &str = "[200~";
const END: &str = "[201~";

/// How long the thread looks for a key before it asks whether it is still
/// wanted, so the longest time that dropping `Keys` takes.
const LOOK: Duration = Duration::from_millis(50);
/// Does not wait. With no time at all crossterm would not even look at the keys
/// that it has read already.
const AT_ONCE: Duration = Duration::from_micros(50);
/// How often somebody who waits for a key asks whether the terminal is still
/// there. The thread cannot tell: if it goes while crossterm looks, crossterm
/// reads the end of it again and again and never returns.
const GONE: Duration = Duration::from_millis(500);

#[derive(Default)]
struct State {
    /// A key can be read. The thread does not look again until it is taken.
    there: bool,
    failed: Option<io::Error>,
    stop: bool,
}

struct Shared {
    state: Mutex<State>,
    taken: Condvar,
    /// For those who wait with other things, and for those who only wait.
    ready: Notify,
    came: Condvar,
    terminal: KeyTerminal,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn look(&self) {
        loop {
            let found = if self.terminal.is_gone() { Err(gone()) } else { crossterm::event::poll(LOOK) };
            let mut s = self.state();
            match found {
                Ok(there) => s.there = there,
                Err(e) => s.failed = Some(e),
            }
            if s.there || s.failed.is_some() {
                self.ready.notify_one();
                self.came.notify_one();
            }
            while (s.there || s.failed.is_some()) && !s.stop {
                s = self.taken.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
            if s.stop {
                return;
            }
        }
    }

    /// What has come, if it has.
    fn take(&self, s: &mut State) -> Option<io::Result<Event>> {
        let e = match s.failed.take() {
            Some(e) => Err(e),
            None if s.there => crossterm::event::read(),
            None if self.terminal.is_gone() => return Some(Err(gone())),
            None => return None,
        };
        // Several may have come at once. Whoever tells typing from pasting relies
        // on this and not on when the thread gets to look.
        s.there = e.is_ok() && !self.terminal.is_gone() && crossterm::event::poll(AT_ONCE).unwrap_or(false);
        self.taken.notify_one();
        Some(e)
    }
}

fn gone() -> io::Error {
    io::ErrorKind::NotConnected.into()
}

/// The keys for somebody who waits for other things as well.
///
/// The stream of crossterm wakes its thread when it goes. That wake-up could
/// arrive together with a key, which then was not noticed until the next one,
/// or too early, and the thread kept the terminal until a key was pressed.
/// Here nothing is woken: the thread only looks, and it has ended when this is
/// gone. What was not taken stays for whoever reads next.
pub struct Keys {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Default for Keys {
    fn default() -> Self {
        let shared = Arc::new(Shared {
            state: Default::default(),
            taken: Condvar::new(),
            ready: Notify::new(),
            came: Condvar::new(),
            terminal: KeyTerminal::now(),
        });
        let s = shared.clone();
        Self { shared, thread: Some(std::thread::spawn(move || s.look())) }
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        self.shared.state().stop = true;
        self.shared.taken.notify_one();
        let Some(t) = self.thread.take() else { return };
        while !t.is_finished() {
            // It may never end. The process does, and takes it along.
            if self.shared.terminal.is_gone() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = t.join();
    }
}

impl Keys {
    async fn next(&self) -> io::Result<Event> {
        loop {
            if let Some(e) = self.shared.take(&mut self.shared.state()) {
                return e;
            }
            let _ = tokio::time::timeout(GONE, self.shared.ready.notified()).await;
        }
    }

    /// For those who wait for nothing else, instead of `crossterm::event::read`.
    pub fn read(&self) -> io::Result<Event> {
        loop {
            if let Some(e) = self.read_for(None)? {
                return Ok(e);
            }
        }
    }
    /// The same, but nothing if none comes within `limit`.
    pub fn read_for(&self, limit: Option<Duration>) -> io::Result<Option<Event>> {
        let end = limit.map(|l| Instant::now() + l);
        let mut s = self.shared.state();
        loop {
            if let Some(e) = self.shared.take(&mut s) {
                return e.map(Some);
            }
            let left = end.map_or(GONE, |e| e.saturating_duration_since(Instant::now()).min(GONE));
            if left.is_zero() {
                return Ok(None);
            }
            s = self.shared.came.wait_timeout(s, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

#[derive(Default)]
pub struct Input {
    keys: Keys,
    batch: Batch,
}

#[derive(Default)]
struct Batch {
    /// Collected and not yet understood. Kept here, because `next` may be
    /// given up at any time.
    held: Vec<Event>,
    deadline: Option<tokio::time::Instant>,
    ready: VecDeque<Event>,
}

impl Input {
    /// A console can strip bracketed paste markers. At an approval, keep
    /// printable keys delivered together as text, even a single shortcut
    /// bundled with Enter. Leave Enter itself to the draft handler.
    pub fn approval_text(&mut self, first: KeyEvent) -> Option<String> {
        self.batch.approval_text(first)
    }

    pub async fn next(&mut self) -> Option<io::Result<Event>> {
        if !cfg!(windows) {
            return Some(self.keys.next().await);
        }
        self.batch.next(|| self.keys.next()).await
    }
}

impl Batch {
    fn approval_text(&mut self, first: KeyEvent) -> Option<String> {
        let ch = text(&Event::Key(first)).filter(|ch| !ch.is_control())?;
        // A reason may be typed immediately after its shortcut.
        if matches!(crate::keys::latin(ch).unwrap_or(ch).to_ascii_lowercase(), 'r' | '/') {
            return None;
        }
        let mut value = ch.to_string();
        let mut count = 0;
        let mut enter = false;
        for event in &self.ready {
            if !released(event) {
                match text(event) {
                    Some(c) if !c.is_control() => value.push(c),
                    c => {
                        enter = c == Some('\n');
                        break;
                    }
                }
            }
            count += 1;
        }
        if !enter && value.len() == ch.len_utf8() {
            return None;
        }
        self.ready.drain(..count);
        Some(value)
    }

    async fn next<F: Future<Output = io::Result<Event>>>(
        &mut self,
        mut read: impl FnMut() -> F,
    ) -> Option<io::Result<Event>> {
        loop {
            if let Some(e) = self.ready.pop_front() {
                return Some(Ok(e));
            }
            if self.held.is_empty() {
                match read().await {
                    Ok(e) => self.held.push(e),
                    e => return Some(e),
                }
                continue;
            }
            // A redraw can cancel next(). Only another input event extends
            // the gap. Drain already available keys first, even after a slow
            // redraw, so a paste cannot become separate submitted lines.
            let due = *self.deadline.get_or_insert_with(|| tokio::time::Instant::now() + patience(&self.held));
            let next = tokio::select! {
                biased;
                event = read() => event.ok(),
                () = async {
                    if tokio::time::Instant::now() < due {
                        tokio::time::sleep_until(due).await;
                    }
                } => None,
            };
            self.deadline = None;
            match next {
                Some(e) => self.held.push(e),
                // What was typed before comes first; the stream says it again.
                None => self.ready.extend(bundle(std::mem::take(&mut self.held))),
            }
        }
    }
}

/// The text a key stands for, if it is one that a paste can consist of.
fn text(e: &Event) -> Option<char> {
    let Event::Key(KeyEvent { code, modifiers, kind, .. }) = e else { return None };
    if *kind == KeyEventKind::Release {
        return None;
    }
    let alt_gr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    let plain = (*modifiers - KeyModifiers::SHIFT).is_empty() || modifiers.contains(alt_gr);
    match code {
        KeyCode::Enter => Some('\n'),
        KeyCode::Char('j') if *modifiers == KeyModifiers::CONTROL => Some('\n'),
        KeyCode::Tab => Some('\t'),
        KeyCode::Esc => Some('\x1b'),
        KeyCode::Char(c) if plain => Some(*c),
        _ => None,
    }
}

fn released(e: &Event) -> bool {
    matches!(e, Event::Key(k) if k.kind == KeyEventKind::Release)
}

/// How long the next key may take and still belong to these.
fn patience(held: &[Event]) -> Duration {
    if open(held) {
        MARKED
    } else if held.iter().filter_map(text).count() >= FAST {
        PASTING
    } else {
        GAP
    }
}

/// Whether the beginning of a marked paste is there, but not its end.
fn open(held: &[Event]) -> bool {
    let s: String = held.iter().filter_map(text).collect();
    s.rfind(START).is_some_and(|at| !s[at..].contains(END))
}

/// Keys that came at once, as what they mean. A key that is no text, such as
/// Ctrl+U or an arrow, may stand directly before or after a paste.
fn bundle(held: Vec<Event>) -> Vec<Event> {
    let mut out = vec![];
    let mut run = vec![];
    for e in held {
        if released(&e) || text(&e).is_some() {
            run.push(e);
        } else {
            out.extend(marked(std::mem::take(&mut run)));
            out.push(e);
        }
    }
    out.extend(marked(run));
    out
}

/// A paste between the marks of the terminal; what stands around it was typed.
fn marked(run: Vec<Event>) -> Vec<Event> {
    let keys: Vec<&Event> = run.iter().filter(|e| !released(e)).collect();
    let all: String = keys.iter().filter_map(|e| text(e)).collect();
    let Some((before, rest)) = all.split_once(&format!("\x1b{START}")) else { return lines(run, &all) };
    let (pasted, after) = rest.split_once(&format!("\x1b{END}")).unwrap_or((rest, ""));
    let typed = |from: usize, n: usize| keys[from..from + n].iter().map(|e| (*e).clone());
    let (first, last) = (before.chars().count(), after.chars().count());
    let mut out: Vec<Event> = typed(0, first).collect();
    out.push(Event::Paste(pasted.into()));
    out.extend(typed(keys.len() - last, last));
    out
}

/// Without marks it is a paste if a line ends in the middle. A line end that
/// stands first or last may as well be somebody's Enter.
fn lines(run: Vec<Event>, all: &str) -> Vec<Event> {
    if all.contains('\x1b') || !all.trim_matches('\n').contains('\n') || all.trim().is_empty() {
        return run;
    }
    vec![Event::Paste(all.into())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn redraws_do_not_restart_the_wait_for_a_key() {
        let mut batch = Batch::default();
        let esc = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let mut first = Some(Ok(esc.clone()));
        let mut read = || {
            let item = first.take();
            async move {
                match item {
                    Some(e) => e,
                    None => std::future::pending().await,
                }
            }
        };
        // A redraw wins the select after the key arrived, before its gap elapsed.
        tokio::select! {
            biased;
            _ = batch.next(&mut read) => panic!("returned before the gap"),
            () = std::future::ready(()) => {}
        }
        tokio::time::sleep(GAP * 2).await;
        tokio::select! {
            biased;
            e = batch.next(&mut read) => assert_eq!(e.unwrap().unwrap(), esc),
            () = std::future::ready(()) => panic!("redraw restarted the gap"),
        }
    }

    fn keys(s: &str) -> Vec<Event> {
        let code = |c| match c {
            '\n' => KeyCode::Enter,
            '\t' => KeyCode::Tab,
            '\x1b' => KeyCode::Esc,
            c => KeyCode::Char(c),
        };
        s.chars()
            .flat_map(|c| {
                let down = KeyEvent::new(code(c), KeyModifiers::NONE);
                [Event::Key(down), Event::Key(KeyEvent { kind: KeyEventKind::Release, ..down })]
            })
            .collect()
    }

    #[test]
    fn an_unmarked_approval_burst_keeps_the_following_enter_separate() {
        for (input, expected) in [
            ("a\n", Some("a")),
            ("untouched draft", Some("untouched draft")),
            ("Rbecause", None),
            ("ㅛ", None),
            ("1", None),
        ] {
            let mut batch = Batch { ready: keys(input).into(), ..Batch::default() };
            let Event::Key(k) = batch.ready.pop_front().unwrap() else { unreachable!() };
            assert_eq!(batch.approval_text(k).as_deref(), expected);
            if input.ends_with('\n') {
                assert_eq!(text(batch.ready.front().unwrap()), Some('\n'));
            }
        }
    }

    #[test]
    fn lines_that_come_at_once_are_a_paste() {
        let paste = |s: &str| vec![Event::Paste(s.into())];
        assert_eq!(bundle(keys("하나\n\ttwo\n")), paste("하나\n\ttwo\n"));
        for typed in ["w", "\n", "yes\n", "\n/next one", "\n\n", "\x1b", "\x1b\n2"] {
            assert_eq!(bundle(keys(typed)), keys(typed), "{typed:?} is no paste");
        }
        // The line is cleared, and at once something is pasted.
        let clear = Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        let mut held = vec![clear.clone()];
        held.extend(keys("a\nb"));
        held.push(clear.clone());
        assert_eq!(bundle(held), [clear.clone(), Event::Paste("a\nb".into()), clear]);
    }

    #[test]
    fn a_paste_may_falter_and_typing_is_not_held_up() {
        assert_eq!(patience(&keys("a")), GAP);
        assert_eq!(patience(&keys("pasted 1")), PASTING);
        assert_eq!(patience(&keys("\x1b[200~a")), MARKED);
    }

    #[test]
    fn marks_of_the_terminal_are_understood() {
        let half = keys("\x1b[200~one\n");
        assert!(open(&half) && !open(&keys("\x1b[200~one\x1b[201~")));
        let out = bundle(keys("a\x1b[200~one line\x1b[201~\n"));
        assert_eq!(out[1], Event::Paste("one line".into()));
        assert!(out.len() == 3 && text(&out[0]) == Some('a') && text(&out[2]) == Some('\n'));
    }
}
