use crate::policy::{Assessment, Risk};
use crate::tool::{Tool, ToolCtx, ToolOutput, opt, s};
use anyhow::{Context, Result, bail};
use globset::GlobBuilder;
use healix_core::{sha256_hex, text};
use healix_platform::sys::with_deadline;
use serde_json::{Value, json};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const FS_LIMIT: Duration = Duration::from_secs(60);
const MAX_READ: u64 = 32 * 1024 * 1024;

fn reads(name: &'static str) -> impl Fn(&Value, &ToolCtx) -> Assessment + Send + Sync {
    move |a, c| Assessment::new(Risk::R0, format!("{name} {}", summary(a))).reads(c.path(s(a, "path")))
}

fn writes(name: &'static str) -> impl Fn(&Value, &ToolCtx) -> Assessment + Send + Sync {
    move |a, c| {
        Assessment::new(Risk::R2, format!("{name} {}", s(a, "path")))
            .writes(c.path(s(a, "path")))
            .because("changes a file")
            .scope(super::FILE_EDITS)
    }
}

fn summary(a: &Value) -> String {
    [opt(a, "pattern"), opt(a, "path")].into_iter().flatten().collect::<Vec<_>>().join(" in ")
}

/// Decode a file, refusing binary content.
pub(crate) fn load(p: &Path) -> Result<String> {
    let m = p.metadata().with_context(|| p.display().to_string())?;
    if m.is_dir() {
        bail!("{} is a directory; use list_directory", p.display());
    }
    if m.len() > MAX_READ {
        bail!("{} is {} MiB; use grep, or exec with head/tail", p.display(), m.len() / 1024 / 1024);
    }
    decode(&std::fs::read(p).with_context(|| p.display().to_string())?, p)
}

pub(crate) fn decode(b: &[u8], p: &Path) -> Result<String> {
    let utf16 = b.starts_with(&[0xff, 0xfe]) || b.starts_with(&[0xfe, 0xff]);
    if !utf16 && b.iter().take(8000).any(|b| *b == 0) {
        bail!("{} is a binary file ({} bytes)", p.display(), b.len());
    }
    let enc = healix_platform::sys::legacy_encoding_label().and_then(|l| text::Encoding::for_label(l.as_bytes()));
    Ok(text::decode(b, "auto", enc.or(Some(text::Encoding::for_label(b"euc-kr").context("encoding")?))))
}

/// Write through a temporary file, keeping permissions.
pub(crate) fn store(p: &Path, content: &[u8]) -> Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).with_context(|| d.display().to_string())?;
    }
    // Follow a symlink so that the link itself is not replaced.
    let p = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let tmp =
        p.with_file_name(format!(".{}.tmp{}", p.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    std::fs::write(&tmp, content).with_context(|| p.display().to_string())?;
    if let Ok(m) = p.metadata() {
        let _ = std::fs::set_permissions(&tmp, m.permissions());
    }
    if let Err(e) = std::fs::rename(&tmp, &p) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| p.display().to_string());
    }
    Ok(())
}

/// Write a file for the model, keeping what was there so that a person can
/// take it back.
async fn replace(c: &ToolCtx, p: &Path, new: &str) -> Result<()> {
    let (c2, q, n) = (c.clone(), p.to_path_buf(), new.to_string());
    with_deadline(FS_LIMIT, &c.cancel, move || {
        let kept = crate::undo::keep(&c2, &q, &n)?;
        store(&q, n.as_bytes()).inspect_err(|_| crate::undo::forget(&c2, kept))
    })
    .await??;
    c.session.live().seen.insert(p.to_path_buf(), sha256_hex(new));
    Ok(())
}

pub fn unified_diff(old: &str, new: &str, a: &str, b: &str) -> String {
    similar::TextDiff::from_lines(old, new).unified_diff().context_radius(3).header(a, b).to_string()
}

/// `+3 -1` for a unified diff.
pub fn changed_lines(diff: &str) -> String {
    let n = |c| diff.lines().skip(2).filter(|l| l.starts_with(c)).count();
    format!("+{} -{}", n('+'), n('-'))
}

/// `old` and `new` as they fit a file. Models write LF; a CRLF file stays one.
fn line_ends(body: &str, a: &Value) -> (String, String) {
    let (old, new) = (s(a, "old"), s(a, "new"));
    if body.contains("\r\n") && !old.contains("\r\n") && !body.contains(old) {
        return (old.replace('\n', "\r\n"), new.replace('\n', "\r\n"));
    }
    (old.into(), new.into())
}

/// What a call would change, for the person who decides about it. Nothing if
/// it would be refused anyway or is too large to keep; the arguments remain.
pub(crate) fn proposed(c: &ToolCtx, tool: &str, a: &Value) -> Option<String> {
    let p = c.path(s(a, "path"));
    // Nothing looks there before somebody has agreed.
    if p.to_str().is_some_and(healix_platform::paths::is_remote) && !p.starts_with(&c.session.workspace) {
        return None;
    }
    let known = c.session.live().seen.get(&p).cloned();
    let body = match known {
        // Without a look at a file that the session has not read.
        Some(hash) => Some(load(&p).ok().filter(|b| sha256_hex(b) == hash)?),
        None => None,
    };
    let (old, new) = match (tool, body) {
        ("write", None) if !p.exists() => (String::new(), s(a, "content").to_string()),
        ("write", Some(b)) => (b, s(a, "content").to_string()),
        ("edit", Some(b)) => {
            let (old, new) = line_ends(&b, a);
            let n = b.matches(&old).count();
            if n == 0 || n > 1 && a["all"] != true {
                return None;
            }
            let out = b.replace(&old, &new);
            (b, out)
        }
        _ => return None,
    };
    Some(unified_diff(&old, &new, "before", "after")).filter(|d| d.len() < 64 * 1024)
}

/// Refuse to overwrite a file that changed since the model last saw it.
fn check_seen(c: &ToolCtx, p: &Path, current: &str) -> Result<()> {
    match c.session.live().seen.get(p) {
        Some(h) if *h == sha256_hex(current) => Ok(()),
        Some(_) => bail!("{} changed since it was read; read it again first", p.display()),
        None => bail!("{} exists but was not read in this session; read it first", p.display()),
    }
}

fn walk(root: &Path, all: bool) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .standard_filters(!all)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .follow_links(false)
        .build()
}

fn rel<'a>(p: &'a Path, base: &Path) -> std::path::Display<'a> {
    p.strip_prefix(base).unwrap_or(p).display()
}

pub fn tools() -> Vec<Tool> {
    let path = json!({"type": "string", "description": "Path, absolute or relative to the workspace"});
    vec![
        Tool::new(
            "files", "read", "Read a text file or look at an image (png, jpeg, gif, webp). Lines are numbered. Use offset and limit for long files.",
            json!({"path": path, "offset?": {"type": "integer", "minimum": 1, "description": "First line"},
                   "limit?": {"type": "integer", "minimum": 1, "description": "Number of lines, default 1000"}}),
        )
        .core()
        .output("numbered lines, then a note if more remain; an image follows in a message of its own")
        .assess(reads("read"))
        .run(|a, c| async move {
            let p = c.path(s(&a, "path"));
            let q = p.clone();
            if let Some(i) = with_deadline(FS_LIMIT, &c.cancel, move || crate::image::load(&q)).await?? {
                // Not every service takes images in the result of a tool.
                let task = c.session.live().task.clone();
                let i = c.rt.show(&task, &c.session, s(&a, "path"), crate::image::READ, &i)?;
                let about = format!("{}, {}x{}", i.mime, i.width, i.height);
                let text = format!("This is an image ({about}). {}", crate::image::FOLLOWS);
                return Ok(ToolOutput::text(text).brief(about));
            }
            let q = p.clone();
            let body = with_deadline(FS_LIMIT, &c.cancel, move || load(&q)).await??;
            c.session.live().seen.insert(p, sha256_hex(&body));
            let from = a["offset"].as_u64().unwrap_or(1) as usize;
            let limit = a["limit"].as_u64().unwrap_or(1000) as usize;
            let total = body.lines().count();
            let brief = match total.saturating_sub(from - 1) {
                n if n > limit => format!("lines {from}-{} of {total}", from + limit - 1),
                n => format!("{n} lines"),
            };
            let mut out = String::new();
            for (i, l) in body.lines().enumerate().skip(from - 1).take(limit) {
                let _ = writeln!(out, "{:>5}\t{}", i + 1, text::truncate_middle(l, 2000).0);
            }
            if from - 1 + limit < total {
                let _ = write!(out, "[lines {from}-{} of {total}]", from + limit - 1);
            } else if out.is_empty() {
                out = format!("[no lines; the file has {total}]");
            }
            Ok(ToolOutput::external(out).brief(brief))
        }),
        Tool::new(
            "files", "write", "Create a file or replace its whole content. An existing file must have been read first.",
            json!({"path": path, "content": {"type": "string"}}),
        )
        .core()
        .risk(Risk::R2)
        .output("confirmation and a diff")
        .assess(writes("write"))
        .run(|a, c| async move {
            let _files = c.rt.files.lock().await;
            let (p, new) = (c.path(s(&a, "path")), s(&a, "content").to_string());
            let old = if p.exists() {
                let q = p.clone();
                let old = with_deadline(FS_LIMIT, &c.cancel, move || load(&q)).await??;
                check_seen(&c, &p, &old)?;
                Some(old)
            } else {
                None
            };
            replace(&c, &p, &new).await?;
            c.ui.event(crate::ui::AgentEvent::FileChanged { path: p.display().to_string() });
            let text = match &old {
                Some(o) => format!("Replaced {}\n{}", p.display(), unified_diff(o, &new, "before", "after")),
                None => format!("Created {} ({} lines)", p.display(), new.lines().count()),
            };
            Ok(ToolOutput::text(text).change(old.as_deref().unwrap_or(""), &new))
        }),
        Tool::new(
            "files", "edit",
            "Replace exact text in a file that was read before. `old` must match exactly and be unique unless `all` is true.",
            json!({"path": path, "old": {"type": "string", "minLength": 1}, "new": {"type": "string"}, "all?": {"type": "boolean"}}),
        )
        .core()
        .risk(Risk::R2)
        .output("unified diff")
        .assess(writes("edit"))
        .run(|a, c| async move {
            let _files = c.rt.files.lock().await;
            let p = c.path(s(&a, "path"));
            let q = p.clone();
            let body = with_deadline(FS_LIMIT, &c.cancel, move || load(&q)).await??;
            check_seen(&c, &p, &body)?;
            let (old, new) = line_ends(&body, &a);
            match body.matches(&old).count() {
                0 => bail!("`old` was not found; it must match the file exactly, including whitespace"),
                1 => {}
                n if a["all"] == true => tracing::debug!(n, "replacing all"),
                n => bail!("`old` occurs {n} times; include more context, or set all=true"),
            }
            let out = body.replace(&old, &new);
            replace(&c, &p, &out).await?;
            c.ui.event(crate::ui::AgentEvent::FileChanged { path: p.display().to_string() });
            let name = p.display().to_string();
            Ok(ToolOutput::text(unified_diff(&body, &out, &name, &name)).change(&body, &out))
        }),
        Tool::new(
            "files", "glob", "Find files by name pattern, e.g. `**/*.log`. Newest first.",
            json!({"pattern": {"type": "string"}, "path?": path, "include_ignored?": {"type": "boolean"}}),
        )
        .core()
        .output("one path per line")
        .assess(reads("glob"))
        .run(|a, c| async move {
            let root = c.path(s(&a, "path"));
            let g = GlobBuilder::new(s(&a, "pattern")).literal_separator(true).build()?.compile_matcher();
            let bare = !s(&a, "pattern").contains(['/', '\\']);
            let (all, rt, stop, ws) = (a["include_ignored"] == true, c.rt.clone(), c.cancel.clone(), c.session.workspace.clone());
            let found = with_deadline(FS_LIMIT, &c.cancel, move || {
                let mut v: Vec<(std::time::SystemTime, PathBuf)> = vec![];
                for e in walk(&root, all).flatten() {
                    if stop.is_cancelled() || v.len() >= 20_000 {
                        break;
                    }
                    let r = e.path().strip_prefix(&root).unwrap_or(e.path());
                    let hit = g.is_match(r) || (bare && e.path().file_name().is_some_and(|n| g.is_match(n)));
                    if hit && e.file_type().is_some_and(|t| t.is_file()) && !rt.policy.read_denied(e.path(), &ws) {
                        let t = e.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
                        v.push((t, r.to_path_buf()));
                    }
                }
                v.sort_by(|a, b| b.cmp(a));
                v
            })
            .await?;
            let mut out: Vec<String> = found.iter().take(300).map(|(_, p)| p.display().to_string()).collect();
            if found.len() > 300 {
                out.push(format!("[{} more]", found.len() - 300));
            }
            let brief = format!("{} files", found.len());
            Ok(ToolOutput::external(if out.is_empty() { "No files match.".into() } else { out.join("\n") }).brief(brief))
        }),
        Tool::new(
            "files", "grep", "Search file contents with a regular expression.",
            json!({"pattern": {"type": "string"}, "path?": path, "glob?": {"type": "string", "description": "Only files with matching names"},
                   "ignore_case?": {"type": "boolean"}, "context?": {"type": "integer", "minimum": 0, "maximum": 20},
                   "max_results?": {"type": "integer", "minimum": 1, "maximum": 2000}, "include_ignored?": {"type": "boolean"}}),
        )
        .core()
        .output("path:line:text per match")
        .assess(reads("grep"))
        .run(|a, c| async move {
            let root = c.path(s(&a, "path"));
            let re = regex::RegexBuilder::new(s(&a, "pattern")).case_insensitive(a["ignore_case"] == true).size_limit(10 << 20).build()?;
            let filter = opt(&a, "glob").map(|g| Ok::<_, globset::Error>(GlobBuilder::new(g).build()?.compile_matcher())).transpose()?;
            let ctx_lines = a["context"].as_u64().unwrap_or(0) as usize;
            let max = a["max_results"].as_u64().unwrap_or(200) as usize;
            let (all, rt, stop, ws) = (a["include_ignored"] == true, c.rt.clone(), c.cancel.clone(), c.session.workspace.clone());
            let (out, hits) = with_deadline(FS_LIMIT, &c.cancel, move || {
                let (mut out, mut hits) = (String::new(), 0);
                for e in walk(&root, all).flatten() {
                    if stop.is_cancelled() || hits >= max {
                        break;
                    }
                    let p = e.path();
                    let named = filter.as_ref().is_none_or(|g| g.is_match(p) || p.file_name().is_some_and(|n| g.is_match(n)));
                    if !e.file_type().is_some_and(|t| t.is_file()) || !named || rt.policy.read_denied(p, &ws) {
                        continue;
                    }
                    let Ok(body) = load(p) else { continue };
                    let lines: Vec<&str> = body.lines().collect();
                    let mut shown = 0;
                    for (i, l) in lines.iter().enumerate().filter(|(_, l)| re.is_match(l)) {
                        if hits >= max {
                            let _ = writeln!(out, "[stopped after {max} matches]");
                            break;
                        }
                        hits += 1;
                        if ctx_lines == 0 {
                            let _ = writeln!(out, "{}:{}:{}", rel(p, &root), i + 1, text::truncate_middle(l, 500).0);
                            continue;
                        }
                        let from = i.saturating_sub(ctx_lines).max(shown);
                        for (j, l) in lines.iter().enumerate().take(i + ctx_lines + 1).skip(from) {
                            let _ = writeln!(out, "{}:{}{}{}", rel(p, &root), j + 1, if j == i { ':' } else { '-' }, text::truncate_middle(l, 500).0);
                        }
                        shown = (i + ctx_lines + 1).min(lines.len());
                    }
                }
                (out, hits)
            })
            .await?;
            let brief = format!("{hits} matches");
            Ok(ToolOutput::external(if out.is_empty() { "No matches.".into() } else { out }).brief(brief))
        }),
        Tool::new(
            "files", "diff", "Compare two files, or a file with given text.",
            json!({"path": path, "other?": path, "text?": {"type": "string"}}),
        )
        .output("unified diff, or a note that there is no difference")
        .assess(|a, c| {
            let r = Assessment::new(Risk::R0, format!("diff {}", s(a, "path"))).reads(c.path(s(a, "path")));
            if let Some(o) = opt(a, "other") { r.reads(c.path(o)) } else { r }
        })
        .run(|a, c| async move {
            let (p, o) = (c.path(s(&a, "path")), opt(&a, "other").map(|o| c.path(o)));
            let given = s(&a, "text").to_string();
            let d = with_deadline(FS_LIMIT, &c.cancel, move || -> Result<String> {
                let left = load(&p)?;
                let (right, name) = match &o {
                    Some(o) => (load(o)?, o.display().to_string()),
                    None => (given, "text".into()),
                };
                Ok(unified_diff(&left, &right, &p.display().to_string(), &name))
            })
            .await??;
            Ok(ToolOutput::external(if d.is_empty() { "No difference.".into() } else { d }))
        }),
        Tool::new("files", "list_directory", "List a directory with sizes and modification times.", json!({"path?": path}))
            .core()
            .output("type, size, time and name per entry")
            .assess(reads("list_directory"))
            .run(|a, c| async move {
                let p = c.path(s(&a, "path"));
                let v = with_deadline(FS_LIMIT, &c.cancel, move || -> Result<Vec<String>> {
                    let mut v = vec![];
                    for e in std::fs::read_dir(&p).with_context(|| p.display().to_string())?.flatten() {
                        let m = e.path().symlink_metadata();
                        let kind = m.as_ref().map_or("?", |m| if m.is_dir() { "dir" } else if m.is_symlink() { "link" } else { "file" });
                        let size = m.as_ref().map_or(0, |m| m.len());
                        let t = m.ok().and_then(|m| m.modified().ok()).map(chrono::DateTime::<chrono::Local>::from);
                        let t = t.map_or(String::new(), |t| t.format("%Y-%m-%d %H:%M").to_string());
                        v.push((kind != "dir", format!("{kind:<4} {size:>12} {t:>16} {}", e.file_name().to_string_lossy())));
                    }
                    v.sort();
                    Ok(v.into_iter().map(|x| x.1).collect())
                })
                .await??;
                let more = v.len().saturating_sub(1000);
                let mut out = v.into_iter().take(1000).collect::<Vec<_>>().join("\n");
                if more > 0 {
                    let _ = write!(out, "\n[{more} more entries]");
                }
                Ok(ToolOutput::external(if out.is_empty() { "The directory is empty.".into() } else { out }))
            }),
    ]
}
