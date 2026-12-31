//! Approval in advance: choosing what need not be asked about, and for how
//! long.
use super::choice::Arm;
use super::transcript::Source;
use super::{Chat, Msg};
use crate::view::{self, bold, clean, cyan, dim, red, yellow};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use healix_agent::grants::REACH;
use healix_agent::typed::{HOLE, is_from};
use healix_core::{Lang, text};
use serde_json::{Value, json};

/// So many keys that were all there already are a paste of a terminal that
/// does not mark pastes.
const FAST: usize = 8;

/// How long, in seconds. The others are this work and until withdrawn.
const HOURS: [i64; 3] = [1, 8, 24];
const DAY: usize = HOURS.len();
const WITHDRAWN: usize = HOURS.len() + 1;

struct Row {
    n: Value,
    what: String,
    risk: String,
    /// What similar operations are, if that can be chosen.
    similar: Option<String>,
    /// Only the call that waits can be approved.
    once: bool,
    /// Exactly this can be granted.
    exact: bool,
    on: bool,
    like: bool,
    /// Refused, not only left open.
    no: bool,
    /// It may read more by itself than what it names.
    loads: bool,
    /// Less reach would not cover who asked.
    least: usize,
    /// What it does beside that, or nothing if the daemon does not say it.
    beside: Option<Vec<String>>,
    /// Not all of it can be read here, so there is no yes.
    unread: bool,
}

/// So many lines of what stands in full above go below the chosen row.
const BESIDE: usize = 4;

/// What the person chooses from.
pub struct Offer {
    input: super::choice::Input,
    prefix: String,
    before: Option<Selection>,
    /// Of the list, or of the approval.
    id: String,
    fingerprint: Value,
    /// It is about the one call that waits now.
    approval: bool,
    rows: Vec<Row>,
    at: usize,
    until: usize,
    reach: usize,
    /// Less would not cover who asked.
    least: usize,
    /// Reach and time as the person set them, whatever the choice needs.
    set: (usize, usize),
    pub(super) arm: Arm,
    pub sent: bool,
}

struct Selection {
    set: (usize, usize),
    rows: Vec<(bool, bool, bool)>,
    reach: usize,
    until: usize,
    least: usize,
}

fn risky(risk: &str) -> bool {
    !matches!(risk, "R0" | "R1" | "R2" | "R3")
}

impl Row {
    fn new(i: &Value, on: bool) -> Self {
        let unread = i["whole"] == false;
        let once = i["grantable"] != true && i["similar"].is_null() && !unread;
        let risk = view::cell(&i["risk"]);
        Self {
            n: i["n"].clone(),
            what: clean(i["summary"].as_str().unwrap_or("")).replace('\n', " "),
            // High impact is never chosen beforehand.
            on: on && !once && !unread && !risky(&risk),
            like: !once && !unread && i["grantable"] != true,
            risk,
            similar: i["similar"].as_str().filter(|_| !unread).map(|s| clean(s).replace('\n', " ")),
            once,
            exact: i["grantable"] == true,
            no: false,
            loads: i["loads"] == true,
            least: i["least"].as_u64().map_or(0, |n| (n as usize).min(REACH.len() - 1)),
            beside: view::details(i),
            unread,
        }
    }
}

impl Row {
    /// What belongs to the chosen one. All of it stands above, with the list
    /// or the request.
    fn below(&self, lang: Lang, width: usize) -> Vec<String> {
        let note = |key: &str| crate::markdown::wrap(&yellow(&format!("  {}", lang.t(key))), width, 2);
        let lines: Vec<&str> = self.beside.iter().flatten().flat_map(|d| d.lines()).collect();
        let mut cut = lines.len() > BESIDE;
        let mut out: Vec<String> = vec![];
        if self.beside.is_none() {
            out.push(note("grant.details_missing"));
        }
        for l in lines.iter().take(BESIDE) {
            let l = format!("  │ {l}");
            cut |= text::width(&l) > width;
            out.push(text::fit(&l, width));
        }
        if cut {
            out.push(note("grant.above"));
        }
        if self.unread {
            out.push(note("grant.not_whole"));
        }
        out
    }
}

impl Offer {
    /// With `typing`, Enter may be meant for something else.
    pub fn list(l: &Value, typing: bool) -> Self {
        let mut rows: Vec<Row> = l["items"].as_array().into_iter().flatten().map(|i| Row::new(i, !typing)).collect();
        // More reach for one of them would be more for all.
        let least = rows.iter().map(|r| r.least).min().unwrap_or(0);
        rows.iter_mut().for_each(|r| r.on &= r.least == least);
        let mut o = Self::new(&l["id"], &l["fingerprint"], rows, false);
        o.fit();
        o
    }
    /// Of the request that waits, for more than this one time.
    pub fn approval(a: &Value) -> Self {
        let c = &a["context"];
        let mut i = json!({"summary": c["summary"], "risk": a["risk"], "grantable": c["grantable"], "similar": c["similar"], "loads": c["loads"],
            "details": c["operation"]["details"]});
        i["n"] = json!(1);
        let mut o = Self::new(&a["id"], &a["fingerprint"], vec![Row::new(&i, true)], true);
        // The person asked for it with a key.
        o.rows[0].on = true;
        o.least = match (c["caller"]["attended"] == true, c["caller"]["subagent"] == true) {
            (false, _) => 2,
            (_, true) => 1,
            _ => 0,
        };
        o.reach = o.least;
        o.until = if o.least == 2 { 1 } else { 0 };
        o
    }
    fn new(id: &Value, fingerprint: &Value, rows: Vec<Row>, approval: bool) -> Self {
        Self {
            input: super::choice::Input::Fresh,
            prefix: String::new(),
            before: None,
            id: id.as_str().unwrap_or("").into(),
            fingerprint: fingerprint.clone(),
            approval,
            rows,
            at: 0,
            until: 0,
            reach: 0,
            least: 0,
            set: (0, 0),
            arm: Arm::default(),
            sent: false,
        }
    }
    /// Reach and time that cover who asked for what is chosen.
    fn fit(&mut self) {
        self.least = self.rows.iter().filter(|r| r.on).map(|r| r.least).max().unwrap_or(self.least);
        (self.reach, self.until) = (self.set.0.max(self.least), self.set.1);
        if self.reach == 2 && self.until == 0 {
            self.until = 1;
        }
        self.until = self.until.min(self.most());
    }
    fn is(&self, open: &Value) -> bool {
        open["id"] == self.id.as_str() && open["fingerprint"] == self.fingerprint
    }
    fn step(&mut self, down: bool) {
        let n = self.rows.len().max(1);
        self.at = if down { (self.at + 1) % n } else { (self.at + n - 1) % n };
    }
    fn loads(&self) -> bool {
        self.rows.iter().any(|r| r.on && r.loads)
    }
    /// The longest that can be chosen.
    fn most(&self) -> usize {
        if self.loads() { DAY } else { WITHDRAWN }
    }
    // A sentence can start with valid scope keys. Undo those tentative
    // changes as soon as we know this line belongs to the draft.
    pub(super) fn draft(&mut self, text: &str) -> String {
        if let Some(before) = self.before.take() {
            self.set = before.set;
            self.reach = before.reach;
            self.until = before.until;
            self.least = before.least;
            for (row, prev) in self.rows.iter_mut().zip(before.rows) {
                (row.on, row.no, row.like) = prev;
            }
        }
        self.input = super::choice::Input::Draft;
        let mut saved = std::mem::take(&mut self.prefix);
        saved.push_str(text);
        saved
    }

    fn shortcut(&mut self, ch: char) -> bool {
        use super::choice::Input;
        if self.input == Input::Draft {
            return false;
        }
        self.before.get_or_insert_with(|| Selection {
            set: self.set,
            rows: self.rows.iter().map(|r| (r.on, r.no, r.like)).collect(),
            reach: self.reach,
            until: self.until,
            least: self.least,
        });
        if !self.key(ch) {
            return false;
        }
        self.input = Input::Fresh;
        self.prefix.push(ch);
        true
    }

    /// Whether the key does something here.
    fn key(&mut self, c: char) -> bool {
        let Some(row) = self.rows.get_mut(self.at) else { return false };
        // The same keys while a Korean keyboard layout is active.
        match healix_tui::keys::latin(c).unwrap_or(c).to_ascii_lowercase() {
            ' ' if !self.approval => (row.on, row.no) = (!row.on && !row.unread, false),
            'n' if !self.approval => (row.on, row.no) = (false, !row.no),
            's' => {
                if row.similar.is_some() {
                    row.like = !row.like || !row.exact;
                    (row.on, row.no) = (true, false);
                }
            }
            't' => {
                self.until = (self.until + 1) % (self.most() + 1);
                // This work is part of one conversation.
                if self.reach == 2 && self.until == 0 {
                    self.until = 1;
                }
                self.set.1 = self.until;
            }
            'w' => {
                let before = self.reach;
                self.reach = (self.reach + 1) % REACH.len();
                self.reach = self.reach.max(self.least);
                if self.reach == 2 && self.until == 0 {
                    self.until = DAY;
                }
                if self.reach != before {
                    self.set = (self.reach, self.until);
                }
            }
            _ => return false,
        }
        if self.approval {
            self.until = self.until.min(self.most());
        } else {
            self.fit();
        }
        true
    }

    /// What is sent for the choice.
    fn answer(&self) -> (&'static str, Value) {
        let covers = |r: &Row| if r.like { "similar" } else { "exact" };
        let mut terms = json!({"reach": REACH[self.reach]});
        match self.until {
            0 => terms["until"] = json!("work"),
            WITHDRAWN => terms["until"] = json!("withdrawn"),
            n => terms["for_secs"] = json!(HOURS[n - 1] * 3600),
        }
        if self.approval {
            terms["covers"] = json!(self.rows.first().map(covers));
            let p = json!({"id": self.id, "fingerprint": self.fingerprint, "decision": "approve", "grant": terms});
            return ("approval.resolve", p);
        }
        let chosen = self.rows.iter().filter(|r| r.on).map(|r| json!({"n": r.n, "covers": covers(r)}));
        terms["chosen"] = chosen.collect();
        terms["refused"] = self.rows.iter().filter(|r| r.no).map(|r| r.n.clone()).collect();
        (terms["id"], terms["fingerprint"]) = (json!(self.id), self.fingerprint.clone());
        ("grant.answer", terms)
    }

    pub fn text(&self, lang: Lang, width: usize, height: usize) -> String {
        let mut out = vec![];
        if !self.approval {
            let (n, all) = (self.rows.iter().filter(|r| r.on).count(), self.rows.len());
            out.push(yellow(&lang.tf("grant.title", &[("n", &n.to_string()), ("all", &all.to_string())])));
        }
        let room = height.saturating_sub(16).clamp(3, 15);
        let from = self.at.saturating_sub(room / 2).min(self.rows.len().saturating_sub(room));
        for (n, r) in self.rows.iter().enumerate().skip(from).take(room) {
            let here = n == self.at;
            let mark = match (self.approval, r.on) {
                (true, _) => "",
                (_, true) => "[x] ",
                _ if r.no => "[-] ",
                _ => "[ ] ",
            };
            let what = match &r.similar {
                Some(s) if r.like => lang.tf("grant.like", &[("what", s)]),
                _ => r.what.clone(),
            };
            let extra = if r.once { format!(" · {}", lang.t("grant.once")) } else { String::new() };
            let head = format!("{} {mark}{} ", if here { "›" } else { " " }, r.risk);
            let l = format!("{head}{what}{extra}");
            // The whole text stands above. What is chosen here is shown in full.
            let l = if here { crate::markdown::wrap(&l, width, text::width(&head)) } else { text::fit(&l, width) };
            let paint = |l: &str| match here {
                true if risky(&r.risk) => red(l),
                true => cyan(l),
                false => l.into(),
            };
            out.push(l.lines().map(paint).collect::<Vec<_>>().join("\n"));
            if here {
                out.extend(r.below(lang, width));
            }
        }
        if self.rows.len() > room {
            out.push(dim(&format!("  … {}/{}", self.at + 1, self.rows.len())));
        }
        let until = match self.until {
            0 => lang.t("grant.until.work"),
            WITHDRAWN => lang.t("grant.until.withdrawn"),
            n => lang.tf("grant.until.hours", &[("n", &HOURS[n - 1].to_string())]),
        };
        let reach = lang.t(&format!("grant.reach.{}", REACH[self.reach]));
        out.push(crate::markdown::wrap(&format!("  {}", bold(&format!("{until} · {reach}"))), width, 2));
        if self.loads() {
            out.push(crate::markdown::wrap(&yellow(&format!("  {}", lang.t("grant.loads"))), width, 2));
        }
        if !self.approval {
            out.push(crate::markdown::wrap(&dim(&format!("  {}", lang.t("grant.rest"))), width, 2));
        }
        let keys = if self.approval { "grant.keys_one" } else { "grant.keys" };
        out.push(crate::markdown::wrap(&dim(&format!("  {}", lang.t(keys))), width, 2));
        out.join("\n")
    }
}

/// All of a list for the scrollback, with nothing left out.
pub fn whole(l: &Value, lang: Lang, width: usize) -> String {
    let mut out = vec![yellow(&lang.t("grant.proposed"))];
    for i in l["items"].as_array().into_iter().flatten() {
        let risk = view::cell(&i["risk"]);
        let risk = if risky(&risk) { red(&risk) } else { risk };
        let what = clean(i["summary"].as_str().unwrap_or(""));
        out.push(crate::markdown::wrap(&format!("  {}. {risk} {what}", i["n"]), width, 5));
        let why = clean(i["why"].as_str().unwrap_or("")).replace('\n', " ");
        let because = lang.reason(&clean(i["reason"].as_str().unwrap_or("")).replace('\n', " "));
        let beside = view::beside(i, lang, width);
        out.extend(beside.lines().skip(1).map(|l| crate::markdown::wrap(l, width, 5)));
        let mut about = vec![];
        if !i["approval"].is_null() {
            about.push(lang.t("grant.waits"));
        }
        // The agent could write what looks like the word of the policy.
        if !because.is_empty() {
            about.push(lang.tf("grant.policy", &[("reason", &because)]));
        }
        if !why.is_empty() {
            about.push(lang.tf("grant.agent", &[("why", &why)]));
        }
        out.extend(about.iter().map(|a| crate::markdown::wrap(&dim(&format!("     {a}")), width, 7)));
    }
    out.join("\n")
}

/// The part of what was typed that became this prompt, such as without the
/// command before it. Nothing, if that is not certain.
pub fn typed_of(line: &str, prompt: &str) -> String {
    let after = line.strip_prefix('/').and_then(|l| l.split_once(char::is_whitespace)).map(|l| l.1);
    // The command was completed with a key.
    let completed = line.strip_prefix(HOLE);
    let fits = [after, completed, Some(line)].into_iter().flatten().map(str::trim).find(|t| is_from(t, prompt));
    fits.unwrap_or(&HOLE.to_string()).into()
}

impl Chat<'_> {
    /// Add what was typed of a prompt, so that a command in it counts.
    pub(super) fn add_typed(&self, p: &mut Value, prompt: &str) {
        if self.can("grants") {
            p["typed"] = json!(typed_of(self.by_hand.trim(), prompt));
        }
    }

    /// Keys that came at once were not typed.
    pub(super) fn hurry(&mut self, k: KeyEvent, waited: bool, from: usize) {
        let text = matches!(k.code, KeyCode::Char(_)) && !k.modifiers.contains(KeyModifiers::CONTROL);
        self.burst = match self.burst.take() {
            _ if !text => None,
            Some((from, n)) if waited => Some((from, n + 1)),
            _ => Some((from, 1)),
        };
        if let Some((from, _)) = self.burst.filter(|b| b.1 >= FAST) {
            self.editor.doubt(from);
        }
    }

    /// The list of the session is this one now, or there is none.
    pub(super) fn set_list(&mut self, l: &Value) {
        // What was left open a moment ago is not offered again at once.
        if l["rest"] == true {
            self.put_off = l["fingerprint"].clone();
            let n = l["items"].as_array().map_or(0, Vec::len).to_string();
            let m = self.app.lang.tf("grant.waiting", &[("n", &n), ("command", "/grants")]);
            self.print(yellow(&m));
        }
        self.list = l.clone();
        let there: Vec<Value> = l["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| i["approval"].clone())
            .filter(|a| !a.is_null())
            .collect();
        // What nobody waits for any more is decided with the list.
        let first = self.approvals.front().map(|a| a["id"].clone());
        self.approvals.retain(|a| !there.contains(&a["id"]));
        if first.is_some_and(|f| there.contains(&f)) {
            self.unstash();
            if !self.approvals.is_empty() && self.mode == "interactive" {
                self.stash();
            }
        }
    }
    /// An operation of the list was decided about elsewhere, or is asked about
    /// by itself now.
    pub(super) fn off_list(&mut self, approval: &Value) {
        if let Some(items) = self.list.get_mut("items").and_then(Value::as_array_mut) {
            let n = items.len();
            items.retain(|i| i["approval"].is_null() || i["approval"] != *approval);
            if items.is_empty() {
                self.list = Value::Null;
            }
            if self.list["items"].as_array().map_or(0, Vec::len) < n && self.offer.as_ref().is_some_and(|o| !o.approval)
            {
                self.close_offer();
            }
        }
    }
    fn close_offer(&mut self) {
        if self.offer.take().is_some_and(|o| !o.approval) && self.approvals.is_empty() && self.question.is_none() {
            self.unstash();
        }
    }

    /// Bring what is offered in line with what is open. What waits comes first.
    pub(super) fn offer_grants(&mut self) {
        // A late Enter from an expired reason must not grant the operation in advance.
        if let Some(id) = &self.dismissed_reason
            && self.list["items"].as_array().is_some_and(|items| items.iter().any(|i| i["approval"] == id.as_str()))
        {
            self.put_off = self.list["fingerprint"].clone();
            self.dismissed_reason = None;
        }
        let front = self.approvals.front().filter(|a| self.longer.as_ref() == Some(&a["id"]));
        let list = (self.approvals.is_empty() && self.question.is_none() && self.asking_switch.is_none())
            .then_some(&self.list)
            .filter(|l| !l.is_null() && self.put_off != l["fingerprint"]);
        let Some(open) = front.or(list).filter(|_| self.mode == "interactive") else {
            return self.close_offer();
        };
        if self.offer.as_ref().is_some_and(|o| o.is(open)) {
            return;
        }
        if front.is_some() {
            self.offer = Some(Offer::approval(open));
            return;
        }
        let open = open.clone();
        let typing = self.typing() || !self.editor.buf.trim().is_empty();
        self.close_offer();
        self.offer = Some(Offer::list(&open, typing));
        self.gap();
        let lang = self.app.lang;
        self.print(Source::laid(open.to_string().len(), move |w| whole(&open, lang, w)));
        self.stash();
    }

    /// Whether the open choice took the key.
    pub(super) fn choose_grants(&mut self, k: KeyEvent) -> bool {
        let last = self.last_key;
        let Some(o) = &mut self.offer else { return false };
        use super::choice::Input;
        let meant = o.arm.meant(last);
        match k.code {
            _ if k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => return false,
            KeyCode::Esc => self.no_grants(),
            KeyCode::Up | KeyCode::Down | KeyCode::Tab if o.input != Input::Draft => {
                o.input = Input::Fresh;
                o.step(k.code != KeyCode::Up);
            }
            KeyCode::Enter if matches!(o.input, Input::Draft | Input::Saved) => {
                o.input = Input::Saved;
                self.print(dim(&self.t("chat.choice.saved")));
            }
            KeyCode::Enter if meant => {
                if !std::mem::replace(&mut o.sent, true) {
                    let (method, p) = o.answer();
                    if o.approval {
                        self.decided = Some(o.id.clone());
                    }
                    self.decide_grants(method, p);
                }
            }
            KeyCode::Char('/') if meant && o.input != Input::Draft && o.prefix.is_empty() => return false,
            KeyCode::Char(c) if meant && o.shortcut(c) => {}
            KeyCode::Char(c) => {
                let text = o.draft(&c.to_string());
                self.keep(&text);
            }
            KeyCode::Backspace if !meant => {
                if let Some(s) = &mut self.stash {
                    s.pop();
                }
            }
            _ => {}
        }
        true
    }
    /// Back to the request, or put the list off.
    fn no_grants(&mut self) {
        let Some(o) = &self.offer else { return };
        if o.approval {
            self.longer = None;
            // The keys of before are not for the request.
            self.choice = None;
            self.offer = None;
            return;
        }
        let p = json!({"id": o.id, "fingerprint": o.fingerprint, "later": true});
        self.put_off = o.fingerprint.clone();
        self.close_offer();
        self.decide_grants("grant.answer", p);
        let m = self.t("grant.later");
        self.print(dim(&m));
    }
    fn decide_grants(&self, method: &'static str, p: Value) {
        let (link, tx, lang) = (self.link.clone(), self.tx.clone(), self.app.lang);
        tokio::spawn(async move {
            if let Err(e) = link.act(method, p).await {
                let _ = tx.send(Msg::Print(red(&lang.reason(&clean(&e.text(lang))))));
                let _ = tx.send(Msg::Unsent);
            }
        });
    }

    /// `/grants`: the list that waits, or what was granted.
    pub(super) fn grants(&mut self) {
        if !self.need("grants") {
            return;
        }
        if self.list.is_null() || self.mode != "interactive" {
            self.words("grant", "grant list");
            return;
        }
        self.put_off = Value::Null;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Value {
        json!({"id": "l", "fingerprint": "f", "items": [
            {"n": 1, "summary": "cargo publish", "risk": "R3", "similar": "cargo publish …", "grantable": true},
            {"n": 2, "summary": "rm -rf build", "risk": "R4", "similar": null, "grantable": true},
            {"n": 3, "summary": "rm -rf $X", "risk": "R4", "similar": null, "grantable": false, "approval": "apr_1"},
            {"n": 4, "summary": "odd", "risk": "R9", "similar": null, "grantable": true},
        ]})
    }

    #[test]
    fn enter_alone_never_grants_the_most() {
        let p = Offer::list(&list(), false).answer().1;
        assert_eq!((&p["chosen"], &p["until"]), (&json!([{"n": 1, "covers": "exact"}]), &json!("work")));
        assert_eq!((&p["reach"], &p["fingerprint"]), (&json!("session"), &json!("f")));
        // The key may be the end of something that was being typed.
        assert_eq!(Offer::list(&list(), true).answer().1["chosen"], json!([]));
    }

    #[test]
    fn keys_choose_what_and_how_long() {
        let mut o = Offer::list(&list(), false);
        assert!(o.key('s') && !o.key('x'));
        o.step(true);
        // There is nothing similar to what is of high impact.
        o.key('ㄴ');
        assert!(!o.rows[1].on);
        o.key(' ');
        o.key('ㅅ');
        let p = o.answer().1;
        assert_eq!(p["chosen"], json!([{"n": 1, "covers": "similar"}, {"n": 2, "covers": "exact"}]));
        assert_eq!((&p["for_secs"], &p["until"]), (&json!(3600), &Value::Null));
        for _ in 0..3 {
            o.key('t');
        }
        assert_eq!(o.answer().1["until"], "withdrawn");
        o.key('t');
        assert_eq!(o.answer().1["until"], "work");
        // Other work than this one has its own time.
        o.key('w');
        o.key('ㅈ');
        let p = o.answer().1;
        assert_eq!((&p["reach"], &p["for_secs"]), (&json!("workspace"), &json!(86400)));
        for _ in 0..5 {
            o.key('t');
            assert_ne!(o.answer().1["until"], "work");
        }
    }

    #[test]
    fn a_no_has_a_key_of_its_own() {
        let mut o = Offer::list(&list(), false);
        assert_eq!(o.answer().1["refused"], json!([]), "what is not chosen is only not chosen");
        o.key('n');
        o.step(true);
        o.key('ㅜ');
        o.step(true);
        o.key('n');
        o.key('n');
        let p = o.answer().1;
        assert_eq!((&p["chosen"], &p["refused"]), (&json!([]), &json!([1, 2])));
        o.step(false);
        o.key(' ');
        assert_eq!(o.answer().1["refused"], json!([1]));
        for lang in [Lang::En, Lang::Ko] {
            let shown = text::strip_ansi(&o.text(lang, 200, 40));
            assert!(shown.contains("[-] R3 cargo publish") && shown.contains(&*lang.t("grant.rest")), "{shown}");
        }
    }

    #[test]
    fn a_list_of_a_schedule_begins_with_what_fits() {
        let item =
            |n: u64, least: u64| json!({"n": n, "summary": "x", "risk": "R3", "grantable": true, "least": least});
        let of = |items: Value| Offer::list(&json!({"id": "l", "fingerprint": "f", "items": items}), false);
        let p = of(json!([item(1, 2)])).answer().1;
        assert_eq!(
            (&p["reach"], &p["for_secs"], p["chosen"].as_array().unwrap().len()),
            (&json!("workspace"), &json!(3600), 1)
        );
        // Beside work of a person it is not chosen beforehand, because more
        // reach would count for all of it.
        let mut o = of(json!([item(1, 0), item(2, 2), item(3, 1)]));
        let p = o.answer().1;
        assert_eq!(
            (&p["reach"], &p["until"], p["chosen"].as_array().unwrap().len()),
            (&json!("session"), &json!("work"), 1)
        );
        // Without it, the others get no more than before.
        o.step(true);
        o.key(' ');
        assert_eq!(o.answer().1["reach"], "workspace");
        o.key(' ');
        assert_eq!(o.answer().1, p);
        o.key(' ');
        for _ in 0..4 {
            let p = o.answer().1;
            assert!(p["reach"] == "workspace" && p["for_secs"].is_u64(), "{p}");
            o.key('w');
        }
        assert_eq!(of(json!([item(3, 1)])).answer().1["reach"], "subagents");
    }

    #[test]
    fn what_the_server_refuses_is_told_in_the_language() {
        for m in [
            "x: a subagent asked for this, so let the approval reach subagents",
            "nobody gave this work by hand, so let the approval reach the workspace, with a time",
            "terraform apply: it can read files that are not compared, so choose this work or a time",
            "this list was changed or answered meanwhile; look at it again",
            "this work is part of one session; choose a time",
            "the time must be in the future",
        ] {
            assert_eq!(Lang::detect(&Lang::Ko.reason(m)), Lang::Ko, "{m}");
        }
    }

    #[test]
    fn what_reads_files_of_its_own_ends_by_itself() {
        let mut l = list();
        l["items"][1]["loads"] = json!(true);
        let mut o = Offer::list(&l, false);
        let warned = |o: &Offer| text::strip_ansi(&o.text(Lang::En, 200, 40)).contains(&*Lang::En.t("grant.loads"));
        for _ in 0..4 {
            o.key('t');
        }
        assert!(o.answer().1["until"] == "withdrawn" && !warned(&o));
        o.step(true);
        o.key(' ');
        assert!(o.answer().1["for_secs"] == 86400 && warned(&o));
        for _ in 0..5 {
            o.key('t');
            assert_ne!(o.answer().1["until"], "withdrawn");
        }
        let a = json!({"id": "a", "risk": "R4", "context": {"summary": "terraform apply", "grantable": true, "loads": true,
            "caller": {"attended": true}}});
        assert!(warned(&Offer::approval(&a)));
    }

    #[test]
    fn a_request_is_granted_to_whoever_made_it() {
        let of = |attended: bool, subagent: bool| {
            Offer::approval(&json!({"id": "a", "fingerprint": "f", "risk": "R4", "context": {"summary": "x",
                "grantable": true, "caller": {"attended": attended, "subagent": subagent}}}))
        };
        let p = of(true, false).answer().1["grant"].clone();
        assert_eq!(p, json!({"covers": "exact", "until": "work", "reach": "session"}));
        assert_eq!(of(true, true).answer().1["grant"]["reach"], "subagents");
        let mut o = of(false, false);
        for _ in 0..4 {
            let g = o.answer().1["grant"].clone();
            assert!(g["reach"] == "workspace" && g["for_secs"] == 3600, "{g}");
            o.key('w');
        }
    }

    #[test]
    fn the_choice_is_shown_whole() {
        let mut l = list();
        l["items"][0]["summary"] = json!(format!("cargo {} END\n\u{1b}[2J", "word ".repeat(40)));
        l["items"][0]["similar"] = Value::Null;
        for lang in [Lang::En, Lang::Ko] {
            let shown = text::strip_ansi(&Offer::list(&l, false).text(lang, 60, 40));
            assert!(shown.contains("END") && shown.contains("[ ] R4 rm -rf build"), "{shown}");
            assert!(shown.lines().all(|l| text::width(l) <= 60), "{shown}");
            let all = text::strip_ansi(&whole(&l, lang, 60));
            assert!(all.contains("END") && all.contains("4. R9 odd"), "{all}");
        }
    }

    #[test]
    fn a_command_before_a_prompt_is_no_part_of_it() {
        let of = |line: &str, prompt: &str| typed_of(line, prompt);
        assert_eq!(of("run it", "run it"), "run it");
        assert_eq!(of("/queue run it", "run it"), "run it");
        assert_eq!(of("\u{fffc}run it", "run it"), "run it");
        assert_eq!(of("see \u{fffc} now", "see all\nof it now"), "see \u{fffc} now");
        for (line, prompt) in
            [("\u{fffc} run it", "do not run it"), ("run it", "run that"), ("/x run it", "never run it")]
        {
            assert!(of(line, prompt).starts_with(HOLE), "{line}");
        }
    }

    fn detailed() -> Value {
        json!({"id": "l", "fingerprint": "f", "items": [
            {"n": 1, "summary": "cargo check", "risk": "R3", "similar": null, "grantable": true, "whole": true, "loads": true,
             "reason": "sets environment variables", "why": "policy: R0", "details": [
                {"name": "env.PATH", "text": "/ws/x:/bin", "left_out": 0},
                {"name": "content", "text": "one⏎\n  2. R0 ls", "left_out": 0}]},
            {"n": 2, "summary": "write b", "risk": "R3", "similar": null, "grantable": false, "whole": false,
             "approval": "apr_12345678", "details": [{"name": "content", "text": "begin", "left_out": 70000}]},
            {"n": 3, "summary": "write c", "risk": "R3", "similar": null, "grantable": false, "whole": false, "details": null},
        ]})
    }

    #[test]
    fn a_list_says_what_the_summaries_do_not() {
        for lang in [Lang::En, Lang::Ko] {
            let all = text::strip_ansi(&whole(&detailed(), lang, 300));
            assert!(all.contains("│ env.PATH = /ws/x:/bin") && all.contains("│ content = one⏎"), "{all}");
            assert!(all.lines().all(|l| !l.starts_with("  2. R0")), "text looks like an item: {all}");
            assert!(all.contains("70000") && all.contains("approval show"), "{all}");
            assert!(all.contains(&*lang.t("grant.details_missing")), "{all}");
            assert!(all.contains(&*lang.t("grant.loads")), "{all}");
            // Whose words these are.
            let policy = lang.tf("grant.policy", &[("reason", &lang.reason("sets environment variables"))]);
            let agent = lang.tf("grant.agent", &[("why", "policy: R0")]);
            let row = |t: &str| all.lines().any(|l| l.trim() == t);
            assert!(row(&policy) && row(&agent), "{all}");

            let mut o = Offer::list(&detailed(), false);
            let shown = text::strip_ansi(&o.text(lang, 300, 50));
            assert!(shown.contains("env.PATH = /ws/x:/bin") && shown.contains(&*lang.t("grant.loads")), "{shown}");
            // What cannot be read whole has no yes, only a no.
            for n in [2, 3] {
                o.step(true);
                o.key(' ');
                o.key('s');
                assert_eq!(o.answer().1["chosen"], json!([{"n": 1, "covers": "exact"}]), "{n}");
                assert!(text::strip_ansi(&o.text(lang, 300, 50)).contains(&*lang.t("grant.not_whole")));
                o.key('n');
            }
            assert_eq!(o.answer().1["refused"], json!([2, 3]));
        }
    }

    #[test]
    fn a_request_for_longer_says_it_too() {
        let a = json!({"id": "a", "risk": "R3", "context": {"summary": "cargo check", "grantable": true,
            "caller": {"attended": true}, "operation": {"details": [{"name": "env.PATH", "text": "/ws/x"}]}}});
        let shown = text::strip_ansi(&Offer::approval(&a).text(Lang::En, 200, 40));
        assert!(shown.contains("env.PATH = /ws/x"), "{shown}");
    }

    #[test]
    fn many_details_leave_room_for_the_keys() {
        let mut l = detailed();
        let many: Vec<Value> =
            (0..40).map(|n| json!({"name": format!("env.K{n}"), "text": "x ".repeat(300)})).collect();
        l["items"][0]["details"] = json!(many);
        let shown = text::strip_ansi(&Offer::list(&l, false).text(Lang::En, 80, 30));
        assert!(shown.lines().count() < 28 && shown.contains("Enter approves"), "{shown}");
        assert!(shown.contains(&*Lang::En.t("grant.above")), "{shown}");
        assert!(text::strip_ansi(&whole(&l, Lang::En, 80)).contains("env.K39 = x"));
    }
}
