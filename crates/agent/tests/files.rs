//! What the file tools leave behind. States that matter: a file in another
//! encoding, with a byte order mark, with CRLF or both kinds of line ends, with
//! bytes that are no text; text that its encoding does not have; something
//! hidden in what the model saw; a file of which it saw only a part, all of it
//! in parts, or that changed in between; and one with another owner or name.
use async_trait::async_trait;
use healix_agent::*;
use healix_core::{Config, Paths};
use healix_providers::Message;
use healix_storage::Db;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct Yes;
#[async_trait]
impl Ui for Yes {
    fn event(&self, _: AgentEvent) {}
    async fn approve(&self, _: &ApprovalRequest) -> Approval {
        Approval::Once
    }
    async fn ask(&self, _: &str, _: &[String]) -> Option<String> {
        None
    }
}

struct Work {
    dir: tempfile::TempDir,
    rt: Arc<Runtime>,
    s: Arc<session::Session>,
    /// The result of each call.
    said: Vec<String>,
}
impl Work {
    fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }
    fn bytes(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.ws().join(name)).unwrap()
    }
    /// What a person sees before the approval.
    fn previews(&self) -> Vec<String> {
        let rows = self.rt.db.rows("SELECT context FROM approvals ORDER BY rowid", []).unwrap();
        let of = |r: &Value| r["context"]["diff"].as_str().unwrap_or("").to_string();
        rows.iter().map(of).collect()
    }
    async fn undo(&self) {
        let order =
            undo::Order { what: undo::What::Undo, discard: undo::Discard::No, conversation: false, by: "t".into() };
        undo::take_back(&self.rt, &self.ws(), &self.s.id, &order, |_, _| Ok(())).await.unwrap();
    }
}

/// Files that are there, and calls that are made one after another.
async fn work(files: &[(&str, &[u8])], calls: &[(&str, Value)]) -> Work {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    for (n, b) in files {
        std::fs::write(ws.join(n), b).unwrap();
    }
    work_in(dir, calls).await
}
async fn work_in(dir: tempfile::TempDir, calls: &[(&str, Value)]) -> Work {
    let steps = calls.iter().enumerate();
    let mut script: Vec<Value> =
        steps.map(|(i, (n, a))| json!({"step": i, "tool_calls": [{"name": n, "arguments": a}]})).collect();
    script.push(json!({"text": "done"}));
    let f = dir.path().join("script.json");
    std::fs::write(&f, json!(script).to_string()).unwrap();
    let mut c = Config::parse_toml("[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\n", &f).unwrap();
    c.providers.get_mut("mock").unwrap().script = Some(f);
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let db = Db::open(&paths.database()).unwrap();
    let rt = Runtime::new(c, paths, db).unwrap();
    let s = rt.create_session("chat", &dir.path().join("ws")).unwrap();
    let o = rt.run_turn(&s, "x", Arc::new(Yes), &CancellationToken::new()).await.unwrap();
    assert_eq!(o.stop, StopKind::Completed);
    let said = rt.sessions.history(&s.id).unwrap().into_iter();
    let said = said.filter_map(|(_, m)| if let Message::Tool { content, .. } = m { Some(content) } else { None });
    Work { said: said.collect(), dir, rt, s }
}

fn read(p: &str) -> (&'static str, Value) {
    ("read", json!({"path": p}))
}
fn edit(p: &str, old: &str, new: &str) -> (&'static str, Value) {
    ("edit", json!({"path": p, "old": old, "new": new}))
}
fn write(p: &str, content: &str) -> (&'static str, Value) {
    ("write", json!({"path": p, "content": content}))
}
fn utf16(s: &str, big: bool) -> Vec<u8> {
    let all = std::iter::once(0xfeff).chain(s.encode_utf16());
    all.flat_map(|u| if big { u.to_be_bytes() } else { u.to_le_bytes() }).collect()
}
/// What a file is taken for that is no UTF: the code page of Windows, or Korean.
fn legacy() -> &'static healix_core::text::Encoding {
    let label = healix_platform::sys::legacy_encoding_label().unwrap_or("euc-kr");
    healix_core::text::encoding(label).unwrap()
}
fn in_legacy(s: &str) -> Vec<u8> {
    let (b, _, missing) = legacy().encode(s);
    assert!(!missing, "{s}");
    b.into_owned()
}
/// A key, and three values that differ, in letters which that encoding has.
fn words() -> [&'static str; 4] {
    if legacy().encode("가").2 { ["Größe", "één", "deux été", "três"] } else { KOREAN }
}
const KOREAN: [&str; 4] = ["이름", "서버 하나", "서버 둘", "서버 셋"];

#[tokio::test]
async fn a_file_keeps_its_encoding() {
    let bom = |s: &str| [b"\xef\xbb\xbf", s.as_bytes()].concat();
    for (name, [key, one, two, three], enc) in [
        (legacy().name(), words(), &in_legacy as &dyn Fn(&str) -> Vec<u8>),
        ("utf-16le", KOREAN, &|s| utf16(s, false)),
        ("utf-16be", KOREAN, &|s| utf16(s, true)),
        ("bom", KOREAN, &bom),
        ("utf-8", KOREAN, &|s| s.as_bytes().to_vec()),
    ] {
        let text = |value: &str| format!("{key}={value}\r\n{key}2=1\r\n");
        let was = &text(one);
        let w = work(
            &[("a", &enc(was)), ("b", &enc(was))],
            &[
                read("a"),
                edit("a", one, two),
                read("b"),
                write("b", &text(two).replace('\r', "")),
                edit("b", two, three),
            ],
        )
        .await;
        assert!(w.said[0].contains(one), "{name}: {}", w.said[0]);
        assert_eq!(w.bytes("a"), enc(&text(two)), "{name}: {}", w.said[1]);
        assert_eq!(w.bytes("b"), enc(&text(three)), "{name}: {:?}", w.said);
        // The person saw exactly that line change, and can take it back.
        assert!(w.previews().iter().all(|d| d.matches("\n-").count() == 1 && d.contains(key)), "{:?}", w.previews());
        for c in undo::changes(&w.rt, &w.s.id).unwrap() {
            assert_eq!((&c["changed_since"], &c["state"]), (&json!(false), &json!("changed")), "{name}");
        }
        w.undo().await;
        assert!(w.bytes("a") == enc(was) && w.bytes("b") == enc(was), "{name}");
    }
}

#[tokio::test]
async fn what_an_encoding_does_not_have_is_refused() {
    let [key, ..] = words();
    let was = in_legacy(&format!("{key}=100\n"));
    let w =
        work(&[("a", &was)], &[read("a"), edit("a", "100", "100 😀"), write("a", &format!("{key}=100 😀\n"))]).await;
    assert_eq!(w.bytes("a"), was);
    for r in &w.said[1..] {
        assert!(r.contains(legacy().name()) && r.contains('😀') && r.contains("not changed"), "{r}");
    }
    assert!(undo::changes(&w.rt, &w.s.id).unwrap().is_empty());
}

#[tokio::test]
async fn bytes_that_are_no_text_are_not_touched() {
    if legacy().is_single_byte() {
        return; // Every byte is a letter there, and stays one.
    }
    let was = b"caf\xe9 = 1\nna\xefve = 2\n";
    let w = work(&[("a", was)], &[read("a"), edit("a", "= 1", "= 3"), write("a", "x")]).await;
    assert_eq!(w.bytes("a"), was);
    assert!(w.said[0].contains("= 1"), "it can still be read");
    assert!(w.said[1..].iter().all(|r| r.contains("would damage it")), "{:?}", w.said);
}

#[tokio::test]
async fn line_ends_stay_as_they_are() {
    let crlf = b"a\r\nb\r\nc\r\n";
    for (was, call, is) in [
        // One line becomes two, also at the end of the file.
        (&crlf[..], edit("f", "b", "b1\nb2"), &b"a\r\nb1\r\nb2\r\nc\r\n"[..]),
        (crlf, edit("f", "a\nb\n", "x\ny\n"), b"x\r\ny\r\nc\r\n"),
        (crlf, edit("f", "c\n", ""), b"a\r\nb\r\n"),
        (crlf, write("f", "a\nz\n"), b"a\r\nz\r\n"),
        (crlf, write("f", ""), b""),
        // Whoever writes them out means them.
        (crlf, edit("f", "b\r\n", "b\n"), b"a\r\nb\nc\r\n"),
        (crlf, write("f", "a\r\nz\r\n"), b"a\r\nz\r\n"),
        (b"a\nb\n", edit("f", "a\r\nb", "x\r\ny"), b"x\ny\n"),
        (b"a\nb\n", write("f", "a\nc\n"), b"a\nc\n"),
        // Both kinds: what is not named stays, and new lines are like most.
        (b"a\r\nb\r\nc\nd\r\n", edit("f", "a", "a\n0"), b"a\r\n0\r\nb\r\nc\nd\r\n"),
        (b"a\r\nb\r\nc\nd\n", edit("f", "c\nd", "x\ny"), b"a\r\nb\r\nx\ny\n"),
        (b"one", edit("f", "one", "one\ntwo"), b"one\ntwo"),
    ] {
        let w = work(&[("f", was)], &[read("f"), call.clone()]).await;
        assert_eq!(String::from_utf8_lossy(&w.bytes("f")), String::from_utf8_lossy(is), "{call:?} {}", w.said[1]);
    }
    let w = work(&[], &[write("new", "a\nb\n")]).await;
    assert_eq!(w.bytes("new"), b"a\nb\n");
}

/// The model cannot know what was hidden from it.
#[tokio::test]
async fn what_was_hidden_is_not_written_over() {
    let was = "name = a\nDB_PASSWORD=s3cr3tpw\nport = 1\n";
    let w = work(
        &[("a", was.as_bytes())],
        &[
            read("a"),
            write("a", "name = b\nDB_PASSWORD=[REDACTED]\nport = 1\n"),
            edit("a", "name = a\nDB_PASSWORD=[REDACTED]", "name = b\nDB_PASSWORD=[REDACTED]"),
            edit("a", "port = 1", "port = 1\nTOKEN=[REDACTED]"),
            write("new", "DB_PASSWORD=[REDACTED]\n"),
            edit("a", "name = a", "name = b"),
        ],
    )
    .await;
    assert!(w.said[0].contains("DB_PASSWORD=[REDACTED]"));
    for r in &w.said[1..5] {
        assert!(r.contains("Error") && r.contains("hidden"), "{r}");
    }
    assert!(!w.ws().join("new").exists());
    assert_eq!(w.bytes("a"), was.replace("name = a", "name = b").as_bytes(), "the rest can be changed");
    // Nobody is shown a change that is refused.
    assert_eq!(w.previews().iter().filter(|d| !d.is_empty()).count(), 1);
    // A file that has the word may keep it.
    let was = "MASK = \"[REDACTED]\"\n";
    let w = work(&[("a", was.as_bytes())], &[read("a"), write("a", "x = 1\nMASK = \"[REDACTED]\"\n")]).await;
    assert_eq!(w.bytes("a"), b"x = 1\nMASK = \"[REDACTED]\"\n");
    // But not in the place of another line.
    let was = "MASK = \"[REDACTED]\"\nDB_PASSWORD=s3cr3tpw\n";
    let w = work(&[("a", was.as_bytes())], &[read("a"), write("a", "DB_PASSWORD=[REDACTED]\n")]).await;
    assert_eq!(w.bytes("a"), was.as_bytes(), "{}", w.said[1]);
}

#[tokio::test]
async fn source_code_can_be_worked_on() {
    let was = "struct Login {\n    pub password: String,\n}\nlet key = std::env::var(\"API_KEY\")?;\n";
    let w = work(
        &[("a.rs", was.as_bytes())],
        &[read("a.rs"), edit("a.rs", "    pub password: String,\n", "    pub password: Secret<String>,\n")],
    )
    .await;
    assert!(w.said[0].contains("pub password: String,"));
    assert!(String::from_utf8(w.bytes("a.rs")).unwrap().contains("Secret<String>"), "{}", w.said[1]);
}

/// A key is recognized as a whole only, but lines are asked for one by one.
#[tokio::test]
async fn a_part_of_a_private_key_shows_nothing() {
    let key = "x\n-----BEGIN PRIVATE KEY-----\nMIIabcdefgh\nijklmnop\n-----END PRIVATE KEY-----\ny\n";
    let calls =
        [("read", json!({"path": "k", "offset": 3, "limit": 1})), ("grep", json!({"pattern": ".", "path": "k"}))];
    let w = work(&[("k", key.as_bytes())], &calls).await;
    assert!(!w.said.concat().contains("MIIabc") && !w.said.concat().contains("ijkl"), "{:?}", w.said);
    assert!(w.said[1].contains("6:y"), "{}", w.said[1]);
}

fn long(n: usize) -> String {
    (1..=n).map(|i| format!("line {i} of an ordinary file, as long as most\n")).collect()
}
/// The first and the last line that a result shows.
fn lines(r: &str) -> (usize, usize) {
    let n = |l: &str| l.split_once('\t')?.0.trim().parse::<usize>().ok();
    let all: Vec<usize> = r.lines().filter_map(n).collect();
    assert!(all.windows(2).all(|w| w[1] == w[0] + 1), "no hole");
    (all[0], all[all.len() - 1])
}

#[tokio::test]
async fn a_long_file_is_read_in_parts_without_a_hole() {
    let body = long(1200);
    let w = work(&[("a", body.as_bytes())], &[read("a")]).await;
    let (from, to) = lines(&w.said[0]);
    assert!(from == 1 && to > 300 && to < 1000, "{to}");
    assert!(w.said[0].contains(&format!("[lines 1-{to} of 1200; continue with offset={}]", to + 1)), "{}", w.said[0]);
    assert!(!w.said[0].contains("bytes omitted"));
    // All of it, in as many parts as it takes.
    let mut calls = vec![];
    let mut at = 1;
    while at <= 1200 {
        calls.push(("read", json!({"path": "a", "offset": at})));
        at += to - 20;
    }
    let mut early = calls[..1].to_vec();
    early.extend([write("a", "new\n"), edit("a", "line 7 ", "line seven ")]);
    calls.push(write("a", "new\n"));
    let w = work(&[("a", body.as_bytes())], &early).await;
    assert!(w.said[1].contains("were shown") && w.said[1].contains("offset="), "{}", w.said[1]);
    assert_eq!(w.bytes("a"), body.replace("line 7 ", "line seven ").as_bytes(), "{}", w.said[2]);
    let w = work(&[("a", body.as_bytes())], &calls).await;
    assert_eq!(w.bytes("a"), b"new\n", "{:?}", w.said.last());
}

#[tokio::test]
async fn parts_and_long_lines() {
    let body = long(30);
    let part = |o: usize, n: usize| ("read", json!({"path": "a", "offset": o, "limit": n}));
    let w = work(&[("a", body.as_bytes())], &[part(1, 10), write("a", "x"), part(11, 20), write("a", "x")]).await;
    assert!(w.said[0].contains("[lines 1-10 of 30; continue with offset=11]"), "{}", w.said[0]);
    assert!(w.said[1].contains("were shown"), "{}", w.said[1]);
    assert_eq!(w.bytes("a"), b"x");
    // A part of another state of the file does not count.
    let calls =
        [part(1, 10), edit("a", "line 3 ", "line three "), part(11, 20), write("a", "x"), read("a"), write("a", "y")];
    let w = work(&[("a", body.as_bytes())], &calls).await;
    assert!(w.said[3].contains("were shown"), "{}", w.said[3]);
    assert_eq!(w.bytes("a"), b"y");
    // Of a line that is too long the middle is missing.
    let body = format!("a\n{}\nb\n", "word ".repeat(2000));
    let w = work(&[("a", body.as_bytes())], &[read("a"), write("a", "x"), edit("a", "b\n", "c\n")]).await;
    assert!(w.said[0].contains("line 2") && w.said[1].contains("edit"), "{:?}", w.said);
    assert!(w.bytes("a").ends_with(b"\nc\n"));
    let w = work(&[("a", b"")], &[read("a"), write("a", "x")]).await;
    assert_eq!(w.bytes("a"), b"x");
}

#[cfg(unix)]
#[tokio::test]
async fn owner_mode_and_other_names_of_a_file_stay() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    for f in ["owned", "linked", "readonly"] {
        std::fs::write(ws.join(f), "a = 1\nand more of it\n").unwrap();
    }
    std::fs::hard_link(ws.join("linked"), ws.join("other")).unwrap();
    symlink("owned", ws.join("link")).unwrap();
    let mode = |f: &str, m| std::fs::set_permissions(ws.join(f), std::fs::Permissions::from_mode(m)).unwrap();
    mode("owned", 0o640);
    mode("readonly", 0o444);
    let root = chown(ws.join("owned"), Some(12345), Some(12346)).is_ok();
    let mut calls = vec![];
    for f in ["link", "linked", "readonly"] {
        calls.extend([read(f), edit(f, "a = 1\nand more of it", "a = 2")]);
    }
    let w = work_in(dir, &calls).await;
    for f in ["owned", "link", "linked", "other", "readonly"] {
        assert_eq!(w.bytes(f), b"a = 2\n", "{f} {:?}", w.said);
    }
    let m = ws.join("owned").metadata().unwrap();
    assert_eq!(m.mode() & 0o7777, 0o640);
    if root {
        assert_eq!((m.uid(), m.gid()), (12345, 12346));
    }
    assert!(ws.join("link").symlink_metadata().unwrap().is_symlink());
    assert_eq!(ws.join("readonly").metadata().unwrap().mode() & 0o7777, 0o444);
    w.undo().await;
    assert_eq!(w.bytes("other"), b"a = 1\nand more of it\n");
    assert_eq!(std::fs::read_dir(&ws).unwrap().count(), 5, "nothing is left over");
}

#[tokio::test]
async fn editing_around_a_token_preserves_its_value() {
    let original = "API_TOKEN=fake987654\nport=8000\n";
    let w = work(
        &[("config", original.as_bytes())],
        &[
            read("config"),
            edit("config", "API_TOKEN=[REDACTED]", "API_TOKEN=[REDACTED]\nother=true"),
            edit("config", "port=8000", "port=8100"),
        ],
    )
    .await;
    assert!(w.said[0].contains("API_TOKEN=[REDACTED]"));
    assert!(w.said[1].contains("hidden"));
    assert_eq!(w.bytes("config"), original.replace("8000", "8100").as_bytes());
}
