//! The clipboard of the desktop that this program runs on, or of the computer
//! that shows its terminal.
//!
//! Reading and writing wait for other programs, never longer than a limit.
use crate::exec::ExecSpec;
use crate::shell::{base64, which};
use std::io::ErrorKind;
use std::time::Duration;

/// Longest sequence for a terminal. Many ignore a longer one without a word.
const MAX_SEQUENCE: usize = 100_000;
/// Bytes of a text that is taken from the clipboard.
const MAX_TEXT: usize = 1_000_000;
const LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    /// The clipboard is on another computer.
    Elsewhere,
    /// No program for it is there.
    NoMeans,
    Empty,
    /// Neither text nor a kind of picture that can be used.
    Kind,
    /// The picture has too many bytes.
    Large,
    /// The text is too long, or too long for a terminal.
    Long,
    /// The program that owns the content does not answer.
    Slow,
    Failed(String),
}
impl Problem {
    /// Names the text for people, `clip.<code>`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Elsewhere => "elsewhere",
            Self::NoMeans => "no_means",
            Self::Empty => "empty",
            Self::Kind => "kind",
            Self::Large => "large",
            Self::Long => "long",
            Self::Slow => "slow",
            Self::Failed(_) => "failed",
        }
    }
    pub fn detail(&self) -> &str {
        if let Self::Failed(e) = self { e } else { "" }
    }
}
impl From<std::io::Error> for Problem {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            ErrorKind::TimedOut => Self::Slow,
            ErrorKind::FileTooLarge => Self::Large,
            _ => Self::Failed(e.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Put {
    /// The system has it.
    Copied,
    /// A terminal was asked, or is to be asked by writing this to it. No
    /// terminal answers whether it did.
    Sent(Option<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(String),
    /// A file as PNG, JPEG, GIF or WebP.
    Picture(Vec<u8>),
}

/// What the environment says about the terminal and the desktop.
#[derive(Debug, Clone, Default, PartialEq)]
struct Place {
    ssh: bool,
    tmux: bool,
    screen: bool,
    wayland: bool,
    x11: bool,
}
impl Place {
    fn new(set: impl Fn(&str) -> bool) -> Self {
        Self {
            ssh: ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].into_iter().any(&set),
            tmux: set("TMUX"),
            screen: set("STY"),
            wayland: set("WAYLAND_DISPLAY"),
            x11: set("DISPLAY"),
        }
    }
    fn here() -> Self {
        Self::new(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
    }
}

type Command = (&'static str, &'static [&'static str]);

/// Programs that take a text from their input, the best first.
#[cfg_attr(windows, allow(dead_code))]
fn writers(p: &Place) -> Vec<Command> {
    if cfg!(target_os = "macos") {
        return vec![("pbcopy", &[])];
    }
    let mut v: Vec<Command> = vec![];
    if p.wayland {
        v.push(("wl-copy", &["--type", "text/plain"]));
    }
    if p.x11 {
        v.push(("xclip", &["-selection", "clipboard", "-in"]));
        v.push(("xsel", &["--clipboard", "--input"]));
    }
    v
}

fn spec(c: Command, scrub: &[String]) -> ExecSpec {
    let mut s = ExecSpec::new(c.0, c.1.iter().copied());
    s.scrub = scrub.to_vec();
    s.timeout = LIMIT;
    if cfg!(target_os = "macos") {
        // Without it pbcopy takes the text for another encoding.
        s.env = vec![("LC_ALL".into(), "en_US.UTF-8".into())];
    }
    s
}

/// Leave out what a terminal would obey when the text is pasted into it.
/// Everything else stays as it is.
fn harmless(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let line_end = c == '\r' && it.peek() == Some(&'\n');
        if !c.is_control() || matches!(c, '\n' | '\t') || line_end {
            out.push(c);
        }
    }
    out
}

/// What asks a terminal to take a text (OSC 52), also through tmux and screen.
fn sequence(text: &str, p: &Place) -> Result<String, Problem> {
    let data = base64(text.as_bytes());
    if data.len() > MAX_SEQUENCE {
        return Err(Problem::Long);
    }
    let plain = format!("\x1b]52;c;{data}\x07");
    Ok(if p.tmux {
        // With `set-clipboard on` tmux obeys the first, with
        // `allow-passthrough on` it hands on the second.
        format!("{plain}\x1bPtmux;{}\x1b\\", plain.replace('\x1b', "\x1b\x1b"))
    } else if p.screen {
        // It hands on what is in such a string, but no long one.
        let mut out = String::new();
        let mut rest = plain.as_str();
        while !rest.is_empty() {
            let (part, r) = rest.split_at(rest.len().min(240));
            out.push_str(&format!("\x1bP{part}\x1b\\"));
            rest = r;
        }
        out
    } else {
        plain
    })
}

/// Put a text into the clipboard of the person in front of the terminal.
/// `scrub` names variables that programs do not get.
pub async fn copy(text: &str, scrub: &[String]) -> Result<Put, Problem> {
    let text = harmless(text);
    if text.is_empty() {
        return Err(Problem::Empty);
    }
    let p = Place::here();
    if !p.ssh && system_copy(&text, &p, scrub).await {
        return Ok(Put::Copied);
    }
    let s = sequence(&text, &p)?;
    if p.tmux && which("tmux").is_some() {
        // Works with the settings that tmux comes with, unlike the sequences.
        let ask = spec(("tmux", &["load-buffer", "-w", "-"]), scrub);
        if ask.exchange(text.as_bytes(), None).await.is_ok() {
            return Ok(Put::Sent(None));
        }
    }
    Ok(Put::Sent(Some(s)))
}

#[cfg(not(windows))]
async fn system_copy(text: &str, p: &Place, scrub: &[String]) -> bool {
    for c in writers(p).into_iter().filter(|c| which(c.0).is_some()) {
        if spec(c, scrub).exchange(text.as_bytes(), None).await.is_ok() {
            return true;
        }
    }
    false
}

/// What is in the clipboard: a picture of up to `max` bytes, or else text.
pub async fn paste(max: usize, scrub: &[String]) -> Result<Content, Problem> {
    let p = Place::here();
    if p.ssh {
        return Err(Problem::Elsewhere);
    }
    system_paste(max, &p, scrub).await
}

/// The type to ask for among those that are offered, and whether it is a picture.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn choose(types: &str) -> Result<(&str, bool), Problem> {
    const PICTURES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
    const TEXTS: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
    let find = |all: &[&str]| all.iter().find_map(|w| types.lines().map(str::trim).find(|t| t.eq_ignore_ascii_case(w)));
    if let Some(t) = find(&PICTURES) {
        return Ok((t, true));
    }
    if let Some(t) = find(&TEXTS) {
        return Ok((t, false));
    }
    Err(if types.trim().is_empty() { Problem::Empty } else { Problem::Kind })
}

#[cfg_attr(windows, allow(dead_code))]
fn text(b: &[u8]) -> Result<Content, Problem> {
    let s = String::from_utf8_lossy(b);
    let s = s.trim_end_matches('\0');
    if s.is_empty() { Err(Problem::Empty) } else { Ok(Content::Text(s.into())) }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn long(e: std::io::Error) -> Problem {
    if e.kind() == ErrorKind::FileTooLarge { Problem::Long } else { e.into() }
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn system_paste(max: usize, p: &Place, scrub: &[String]) -> Result<Content, Problem> {
    let mut problem = Problem::NoMeans;
    let programs: [(bool, Command, &[&str]); 2] = [
        (p.wayland, ("wl-paste", &["--list-types"]), &["--no-newline", "--type"]),
        (
            p.x11,
            ("xclip", &["-selection", "clipboard", "-out", "-target", "TARGETS"]),
            &["-selection", "clipboard", "-out", "-target"],
        ),
    ];
    for (_, list, get) in programs.into_iter().filter(|x| x.0 && which(x.1.0).is_some()) {
        let types = match spec(list, scrub).exchange(b"", Some(64 * 1024)).await {
            Ok(t) => String::from_utf8_lossy(&t).into_owned(),
            Err(e) if e.kind() == ErrorKind::TimedOut => return Err(Problem::Slow),
            // They also end like this when the clipboard is empty.
            Err(_) => {
                problem = Problem::Empty;
                continue;
            }
        };
        let (kind, picture) = match choose(&types) {
            Ok(t) => t,
            Err(e) => {
                problem = e;
                continue;
            }
        };
        let mut s = spec((list.0, get), scrub);
        s.args.push(kind.into());
        return if picture {
            let b = s.exchange(b"", Some(max)).await?;
            if b.is_empty() { Err(Problem::Empty) } else { Ok(Content::Picture(b)) }
        } else {
            text(&s.exchange(b"", Some(MAX_TEXT)).await.map_err(long)?)
        };
    }
    // It knows no types, so that it cannot say whether there is a picture.
    if problem == Problem::NoMeans && p.x11 && which("xsel").is_some() {
        let s = spec(("xsel", &["--clipboard", "--output"]), scrub);
        let b = s.exchange(b"", Some(MAX_TEXT)).await.map_err(long)?;
        return text(&b).map_err(|_| Problem::NoMeans);
    }
    Err(problem)
}

/// Says what there is, and the content in Base64. A picture of another kind
/// becomes PNG. Finder offers the icon of a file as a picture; the file is
/// what is meant.
#[cfg(target_os = "macos")]
const READ: &str = r#"
ObjC.import('AppKit');
function run() {
  const board = $.NSPasteboard.generalPasteboard;
  const out = (kind, data) => kind + ' ' + ObjC.unwrap(data.base64EncodedStringWithOptions(0));
  const words = s => out('text', s.dataUsingEncoding($.NSUTF8StringEncoding));
  const file = board.stringForType('public.file-url');
  if (!file.isNil()) {
    const url = $.NSURL.URLWithString(file);
    if (!url.isNil() && !url.filePathURL.isNil()) return words(url.filePathURL.path);
  }
  const png = board.dataForType('public.png');
  if (!png.isNil()) return out('picture', png);
  const tiff = board.dataForType('public.tiff');
  if (!tiff.isNil()) {
    const map = $.NSBitmapImageRep.imageRepWithData(tiff);
    if (!map.isNil()) return out('picture', map.representationUsingTypeProperties(4, $.NSDictionary.dictionary));
  }
  const text = board.stringForType('public.utf8-plain-text');
  if (!text.isNil()) return words(text);
  return board.types.count > 0 ? 'other ' : 'empty ';
}"#;

#[cfg(target_os = "macos")]
async fn system_paste(max: usize, _: &Place, scrub: &[String]) -> Result<Content, Problem> {
    if which("osascript").is_none() {
        return Err(Problem::NoMeans);
    }
    let mut s = spec(("osascript", &["-l", "JavaScript", "-e", READ]), scrub);
    // It has to start, and perhaps to convert a large picture.
    s.timeout = LIMIT * 2;
    let out = s.exchange(b"", Some(max.max(MAX_TEXT).div_ceil(3) * 4 + 100)).await?;
    let out = String::from_utf8_lossy(&out);
    let (kind, data) = out.trim_end().split_once(' ').unwrap_or((out.trim_end(), ""));
    let bytes = || crate::shell::unbase64(data).ok_or_else(|| Problem::Failed("osascript".into()));
    match kind {
        "picture" => Some(bytes()?).filter(|b| b.len() <= max).map(Content::Picture).ok_or(Problem::Large),
        "text" => text(&Some(bytes()?).filter(|b| b.len() <= MAX_TEXT).ok_or(Problem::Long)?),
        "other" => Err(Problem::Kind),
        "empty" => Err(Problem::Empty),
        _ => Err(Problem::Failed("osascript".into())),
    }
}

/// Run something that may wait for another program for good.
#[cfg(windows)]
async fn aside<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Problem> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    // No thread of the runtime, whose end would wait for it.
    std::thread::spawn(move || tx.send(f()));
    match tokio::time::timeout(LIMIT, rx).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(_)) => Err(Problem::Failed("the clipboard could not be used".into())),
        Err(_) => Err(Problem::Slow),
    }
}
#[cfg(windows)]
async fn system_copy(text: &str, _: &Place, _: &[String]) -> bool {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    aside(move || win::put(win::TEXT, bytes_of(&text))).await.is_ok_and(|r| r.is_ok())
}
#[cfg(windows)]
fn bytes_of(s: &[u16]) -> Vec<u8> {
    s.iter().flat_map(|c| c.to_le_bytes()).collect()
}
#[cfg(windows)]
async fn system_paste(max: usize, _: &Place, _: &[String]) -> Result<Content, Problem> {
    aside(move || win::read(max)).await?
}

/// Where the pixels of a bitmap without a file header (`CF_DIB`) begin, if it
/// is one whose pixels are all there. GDI+ believes what the header says.
#[cfg_attr(not(windows), allow(dead_code))]
fn pixels(b: &[u8]) -> Option<usize> {
    let at = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let header = at(0)?;
    let (w, h) = (at(4)? as i32, at(8)? as i32);
    let bits = u32::from(u16::from_le_bytes(b.get(14..16)?.try_into().ok()?));
    let (packed, colors) = (at(16)?, at(32)?);
    if !(40..=1024).contains(&header) || !(1..=30_000).contains(&w) || !(1..=30_000).contains(&h.unsigned_abs()) {
        return None;
    }
    let masks = match (packed, header) {
        (0, _) => 0,
        (3, 40) => 12,
        (6, 40) => 16,
        (3 | 6, _) => 0,
        _ => return None,
    };
    let table = match (bits, colors) {
        (1 | 4 | 8, 0) => 1 << bits,
        (1 | 4 | 8 | 16 | 24 | 32, 0..=256) => colors,
        _ => return None,
    };
    let start = u64::from(header) + masks + u64::from(table) * 4;
    let row = (w as u64 * u64::from(bits)).div_ceil(32) * 4;
    (start + row * u64::from(h.unsigned_abs()) <= b.len() as u64).then_some(start as usize)
}

#[cfg(windows)]
mod win {
    use super::{Content, MAX_TEXT, Problem, pixels};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::Graphics::GdiPlus::{
        GdipCreateBitmapFromGdiDib, GdipDisposeImage, GdipSaveImageToStream, GdiplusShutdown, GdiplusStartup,
        GdiplusStartupInput,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, CountClipboardFormats, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
    use windows_sys::Win32::UI::Shell::{
        IStream_Read, IStream_Reset, IStream_Size, IUnknown_AtomicRelease, SHCreateMemStream,
    };
    use windows_sys::core::GUID;

    /// `CF_UNICODETEXT` and `CF_DIB`.
    pub const TEXT: u32 = 13;
    pub const BITMAP: u32 = 8;
    /// The encoder for PNG that every GDI+ has.
    const PNG: GUID = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
    /// A picture of 8000 by 8000 pixels has less.
    const MAX_BITMAP: usize = 300_000_000;

    /// The clipboard, which one program at a time can use.
    struct Open;
    impl Open {
        fn new() -> Result<Self, Problem> {
            for _ in 0..40 {
                // SAFETY: no window is needed; closed when this is dropped.
                if unsafe { OpenClipboard(null_mut()) } != 0 {
                    return Ok(Self);
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(Problem::Slow)
        }
    }
    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: opened by this thread.
            unsafe { CloseClipboard() };
        }
    }

    pub fn png_format() -> u32 {
        let name: Vec<u16> = "PNG\0".encode_utf16().collect();
        // SAFETY: the name ends with a zero.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    /// The bytes in one format. Nothing if there are none, or more than `max`.
    fn get(_: &Open, format: u32, max: usize) -> Result<Option<Vec<u8>>, Problem> {
        // SAFETY: the memory belongs to the clipboard, which stays open, and is
        // read only while it is locked and within its size.
        unsafe {
            if format == 0 || IsClipboardFormatAvailable(format) == 0 {
                return Ok(None);
            }
            let h = GetClipboardData(format);
            if h.is_null() {
                return Ok(None);
            }
            let size = GlobalSize(h);
            if size > max {
                return Err(Problem::Large);
            }
            let p = GlobalLock(h);
            if p.is_null() {
                return Ok(None);
            }
            let v = std::slice::from_raw_parts(p.cast::<u8>(), size).to_vec();
            GlobalUnlock(h);
            Ok(Some(v))
        }
    }

    pub fn put(format: u32, data: Vec<u8>) -> Result<(), Problem> {
        let failed = || Problem::Failed(std::io::Error::last_os_error().to_string());
        // SAFETY: the memory is as large as what is written into it, and belongs
        // to the clipboard once that has taken it.
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
            if h.is_null() {
                return Err(failed());
            }
            let p = GlobalLock(h);
            if p.is_null() {
                GlobalFree(h);
                return Err(failed());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p.cast::<u8>(), data.len());
            GlobalUnlock(h);
            let taken = Open::new().and_then(|_open| {
                if EmptyClipboard() == 0 || SetClipboardData(format, h).is_null() { Err(failed()) } else { Ok(()) }
            });
            if taken.is_err() {
                GlobalFree(h);
            }
            taken
        }
    }

    pub fn read(max: usize) -> Result<Content, Problem> {
        let open = Open::new()?;
        // What programs offer beside the bitmap keeps its transparency.
        let ready = get(&open, png_format(), max).unwrap_or(None);
        if let Some(b) = ready.filter(|b| b.starts_with(b"\x89PNG\r\n\x1a\n")) {
            return Ok(Content::Picture(b));
        }
        if let Some(b) = get(&open, BITMAP, MAX_BITMAP)? {
            // Others may use it meanwhile.
            drop(open);
            let png = png(&b).ok_or(Problem::Kind)?;
            return if png.len() > max { Err(Problem::Large) } else { Ok(Content::Picture(png)) };
        }
        if let Some(b) = get(&open, TEXT, MAX_TEXT * 2).map_err(|_| Problem::Long)? {
            let wide: Vec<u16> =
                b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            let s = String::from_utf16_lossy(&wide);
            return if s.is_empty() { Err(Problem::Empty) } else { Ok(Content::Text(s)) };
        }
        // SAFETY: no preconditions.
        Err(if unsafe { CountClipboardFormats() } == 0 { Problem::Empty } else { Problem::Kind })
    }

    /// Let GDI+ write a bitmap as PNG.
    fn png(dib: &[u8]) -> Option<Vec<u8>> {
        let start = pixels(dib)?;
        // The header holds numbers of four bytes and has to be aligned to them.
        let mut head = vec![0u32; start.div_ceil(4)];
        // SAFETY: `pixels` has checked that header and pixels are inside `dib`,
        // which outlives the image made of it. GDI+ does not write to the
        // pixels. Everything that is created is released once.
        unsafe {
            std::ptr::copy_nonoverlapping(dib.as_ptr(), head.as_mut_ptr().cast::<u8>(), start);
            let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
            let mut token = 0;
            if GdiplusStartup(&mut token, &input, null_mut()) != 0 {
                return None;
            }
            let mut out = None;
            let mut map = null_mut();
            let bits = dib.as_ptr().add(start).cast_mut().cast();
            if GdipCreateBitmapFromGdiDib(head.as_ptr().cast(), bits, &mut map) == 0 {
                let mut stream = SHCreateMemStream(null(), 0);
                if !stream.is_null() {
                    let mut size = 0;
                    if GdipSaveImageToStream(map.cast(), stream, &PNG, null()) == 0
                        && IStream_Size(stream, &mut size) >= 0
                        && IStream_Reset(stream) >= 0
                        && let Ok(size) = u32::try_from(size)
                    {
                        let mut v = vec![0u8; size as usize];
                        if IStream_Read(stream, v.as_mut_ptr().cast(), size) >= 0 {
                            out = Some(v);
                        }
                    }
                    IUnknown_AtomicRelease(&mut stream);
                }
                GdipDisposeImage(map.cast());
            }
            GdiplusShutdown(token);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_place_decides_about_the_way() {
        let place = |names: &[&str]| Place::new(|k| names.contains(&k));
        assert!(place(&["SSH_TTY"]).ssh && place(&["SSH_CONNECTION", "DISPLAY"]).ssh && !place(&["DISPLAY"]).ssh);
        let names = |p: &[&str]| writers(&place(p)).iter().map(|w| w.0).collect::<Vec<_>>();
        if cfg!(target_os = "macos") {
            assert_eq!(names(&[]), ["pbcopy"]);
        } else {
            assert_eq!(names(&["WAYLAND_DISPLAY", "DISPLAY"]), ["wl-copy", "xclip", "xsel"]);
            assert!(names(&[]).is_empty());
        }
    }

    #[test]
    fn a_terminal_is_asked_in_its_way() {
        let p = Place::default();
        assert_eq!(sequence("foo", &p).unwrap(), "\x1b]52;c;Zm9v\x07");
        let tmux = sequence("foo", &Place { tmux: true, ..p.clone() }).unwrap();
        assert_eq!(tmux, "\x1b]52;c;Zm9v\x07\x1bPtmux;\x1b\x1b]52;c;Zm9v\x07\x1b\\");
        let text = "x".repeat(1000);
        let screen = sequence(&text, &Place { screen: true, ..p.clone() }).unwrap();
        let parts: Vec<&str> = screen.split_terminator("\x1b\\").map(|s| s.strip_prefix("\x1bP").unwrap()).collect();
        assert!(parts.iter().all(|s| s.len() <= 240));
        assert_eq!(parts.concat(), sequence(&text, &p).unwrap());
        assert!(sequence(&"x".repeat(75_000), &p).is_ok());
        assert_eq!(sequence(&"x".repeat(75_001), &p), Err(Problem::Long));
    }

    #[test]
    fn only_what_a_terminal_obeys_is_left_out() {
        let s = "a\tb\r\nc  \n\n\u{1b}[31md\u{7}\u{9b}2J\re\u{0}한글 👨‍👩‍👧\u{a0}";
        assert_eq!(harmless(s), "a\tb\r\nc  \n\n[31md2Je한글 👨‍👩‍👧\u{a0}");
    }

    #[test]
    fn a_picture_is_preferred_to_text() {
        assert_eq!(choose("TARGETS\nimage/jpeg\nimage/png\ntext/html"), Ok(("image/png", true)));
        assert_eq!(choose("text/html\ntext/plain\nUTF8_STRING\n"), Ok(("UTF8_STRING", false)));
        assert_eq!(choose("TARGETS\nimage/bmp\n"), Err(Problem::Kind));
        assert_eq!(choose(" \n"), Err(Problem::Empty));
    }

    /// Two by two pixels with 24 bits.
    fn bitmap() -> Vec<u8> {
        let mut b: Vec<u8> =
            [40u32, 2, 2, 1 | 24 << 16, 0, 0, 0, 0, 0, 0].iter().flat_map(|n| n.to_le_bytes()).collect();
        b.extend([0, 0, 255, 0, 255, 0, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0]);
        b
    }

    #[test]
    fn a_bitmap_is_as_large_as_it_says() {
        let b = bitmap();
        assert_eq!(pixels(&b), Some(40));
        for n in 0..b.len() {
            assert_eq!(pixels(&b[..n]), None);
        }
        let with = |at: usize, n: u32| {
            let mut b = b.clone();
            b[at..at + 4].copy_from_slice(&n.to_le_bytes());
            pixels(&b)
        };
        // From top to bottom, then sizes and kinds that are not to be believed.
        assert_eq!(with(8, -2i32 as u32), Some(40));
        for (at, n) in [(0, 12), (0, u32::MAX), (4, 0), (4, u32::MAX), (8, 1 << 31), (16, 1), (16, 5), (32, u32::MAX)] {
            assert_eq!(with(at, n), None, "{at} {n}");
        }
        assert_eq!(with(4, 3), None, "wider than the pixels that are there");
        assert_eq!(with(16, 3), None, "the masks take the place of pixels");
    }

    /// The clipboard of the desktop is the person's, so only on CI machines.
    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn the_clipboard_of_the_system() {
        if std::env::var_os("CI").is_none() || Place::here().ssh {
            return;
        }
        let s = "한글 \"$x\"\n  second `line` 👨‍👩‍👧\n";
        assert_eq!(copy(s, &[]).await, Ok(Put::Copied));
        assert_eq!(paste(1000, &[]).await, Ok(Content::Text(s.into())));
        #[cfg(windows)]
        win::put(win::BITMAP, bitmap()).unwrap();
        #[cfg(target_os = "macos")]
        {
            // TIFF only, as some programs offer it.
            const SCRIPT: &str = "ObjC.import('AppKit');
                const map = $.NSBitmapImageRep.alloc.initWithBitmapDataPlanesPixelsWidePixelsHighBitsPerSampleSamplesPerPixelHasAlphaIsPlanarColorSpaceNameBytesPerRowBitsPerPixel(
                    null, 2, 2, 8, 4, true, false, $.NSDeviceRGBColorSpace, 0, 0);
                const b = $.NSPasteboard.generalPasteboard; b.clearContents;
                if (!b.setDataForType(map.TIFFRepresentation, 'public.tiff')) throw 'not set';";
            let mut set = spec(("osascript", &["-l", "JavaScript", "-e", SCRIPT]), &[]);
            // The first start on a machine can be slow.
            set.timeout = Duration::from_secs(60);
            set.exchange(b"", None).await.unwrap();
        }
        let Ok(Content::Picture(p)) = paste(100_000, &[]).await else { panic!("no picture") };
        assert!(p.starts_with(b"\x89PNG\r\n\x1a\n") && p[16..24] == [0, 0, 0, 2, 0, 0, 0, 2], "{p:?}");
        assert_eq!(paste(20, &[]).await, Err(Problem::Large));
        #[cfg(windows)]
        {
            // What another program offers as PNG goes as it is.
            win::put(win::png_format(), p.clone()).unwrap();
            assert_eq!(paste(100_000, &[]).await, Ok(Content::Picture(p)));
        }
    }
}
