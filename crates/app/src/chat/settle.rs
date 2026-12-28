//! Waits until the size of the terminal stays as it is.
use std::time::{Duration, Instant};

/// Nothing is drawn for so long after a change.
const QUIET: Duration = Duration::from_millis(100);

/// While somebody drags the edge of a window, the terminal moves the rows
/// around with every step. What is drawn in between lands where nobody can
/// tell, so it waits. Everything else goes on.
pub struct Settle {
    size: (u16, u16),
    until: Option<Instant>,
    /// It had another width since something was drawn. Not every terminal has
    /// its rows as they were when the width is what it was.
    pub other: bool,
}
impl Settle {
    pub fn new(size: (u16, u16)) -> Self {
        Self { size, until: None, other: false }
    }
    /// The terminal told of a change.
    pub fn changed(&mut self, now: Instant) {
        self.until = Some(now + QUIET);
    }
    /// Whether to draw now. `size` is asked for each time, as not every
    /// terminal tells.
    pub fn is_quiet(&mut self, size: (u16, u16), now: Instant) -> bool {
        if size != self.size {
            self.other |= size.0 != self.size.0;
            self.size = size;
            self.changed(now);
        }
        if self.until.is_some_and(|t| now < t) {
            return false;
        }
        self.until = None;
        true
    }
    /// When to look again.
    pub fn due(&self) -> Option<Instant> {
        self.until
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_waits_for_the_last_change() {
        let (a, b) = ((100, 30), (40, 30));
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut s = Settle::new(a);
        assert!(s.is_quiet(a, at(0)) && s.due().is_none());
        // Told of, also if the size is the same by the time it is looked at.
        s.changed(at(10));
        assert!(!s.is_quiet(b, at(20)));
        assert!(!s.is_quiet(b, at(119)));
        s.changed(at(119));
        assert!(!s.is_quiet(b, at(121)) && s.due() == Some(at(219)));
        assert!(s.is_quiet(b, at(219)) && s.due().is_none());
        // Not told of.
        assert!(!s.is_quiet(a, at(500)));
        assert!(!s.is_quiet(b, at(550)));
        assert!(!s.is_quiet(b, at(649)) && s.is_quiet(b, at(650)));
        // There and back is a change as well, but not of the height alone.
        assert!(std::mem::take(&mut s.other));
        assert!(!s.is_quiet((40, 9), at(700)) && s.is_quiet((40, 9), at(800)) && !s.other);
        assert!(!s.is_quiet(a, at(900)) && !s.is_quiet((40, 9), at(950)) && s.is_quiet((40, 9), at(1050)));
        assert!(s.other);
    }
}
