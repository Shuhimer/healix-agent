//! Running programs that require a terminal (Unix PTY, Windows ConPTY).
use crate::exec::ExecSpec;
use anyhow::Result;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

pub struct PtyOutput {
    pub text: String,
    pub exit_code: Option<u32>,
    pub timed_out: bool,
}

/// Run `argv` in a terminal, sending `input` first. Blocks the calling thread;
/// use from `spawn_blocking`. Of `spec`, the program itself is not used.
pub fn run(argv: &[String], input: &str, spec: &ExecSpec, cancel: &CancellationToken) -> Result<PtyOutput> {
    let ExecSpec { cwd, env, scrub, timeout, max_output, sandbox, .. } = spec;
    let (timeout, max) = (*timeout, *max_output);
    let pair = native_pty_system().openpty(PtySize { rows: 40, cols: 120, pixel_width: 0, pixel_height: 0 })?;
    anyhow::ensure!(!argv.is_empty(), "empty command");
    #[cfg(target_os = "macos")]
    let argv = &match sandbox {
        Some(l) => l.wrap(argv, pair.master.tty_name().as_deref())?,
        None => argv.to_vec(),
    };
    let mut cmd = CommandBuilder::new(&argv[0]);
    cmd.args(&argv[1..]);
    if let Some(d) = cwd {
        cmd.cwd(d);
    }
    let probe = crate::ExecSpec { scrub: scrub.to_vec(), ..crate::ExecSpec::new("", [""; 0]) };
    for k in probe.scrubbed_names() {
        cmd.env_remove(k);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.env(healix_core::brand::env_name(healix_core::brand::AGENT_CHILD_SUFFIX), "1");
    if let Some((k, v)) = crate::shell::only_from_path() {
        cmd.env(k, v);
    }
    cmd.env("TERM", "xterm");
    // The slave has to be closed here, or the output never ends.
    let mut child = {
        let slave = pair.slave;
        match sandbox {
            None => slave.spawn_command(cmd)?,
            #[cfg(target_os = "linux")]
            Some(l) => l.start(pair.master.tty_name().as_deref(), move || slave.spawn_command(cmd))??,
            #[cfg(target_os = "macos")]
            Some(_) => slave.spawn_command(cmd)?,
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            Some(l) => return Err(l.refuse().into()),
        }
    };
    #[cfg(windows)]
    let mut tree = crate::exec::Tree::from_handle(child.as_raw_handle());
    #[cfg(unix)]
    let mut tree = crate::exec::Tree::from_pid(child.process_id().unwrap_or(0));

    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = buf.clone();
    let mut reader = pair.master.try_clone_reader()?;
    // ConPTY keeps the pipe open after the child exits, so the reader is
    // detached and ends when the master is dropped.
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = reader.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut b = sink.lock().unwrap_or_else(|e| e.into_inner());
            b.extend_from_slice(&chunk[..n]);
            let excess = b.len().saturating_sub(max);
            b.drain(..excess);
        }
    });
    let mut writer = pair.master.take_writer()?;
    if cfg!(windows) {
        // ConPTY asks for the cursor position at startup and waits for a reply.
        let _ = writer.write_all(b"\x1b[1;1R");
    }
    let _ = writer.write_all(input.as_bytes());
    let _ = writer.flush();

    let start = Instant::now();
    let (exit_code, timed_out) = loop {
        if let Some(s) = child.try_wait()? {
            break (Some(s.exit_code()), false);
        }
        if start.elapsed() > timeout || cancel.is_cancelled() {
            tree.kill();
            let _ = child.kill();
            let _ = child.wait();
            break (None, !cancel.is_cancelled());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    tree.release();
    let settle = Instant::now();
    while !reader.is_finished() && settle.elapsed() < Duration::from_millis(400) {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(writer);
    drop(pair.master);
    let bytes = std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()));
    let text = healix_core::text::strip_ansi(&String::from_utf8_lossy(&bytes)).replace("\r\n", "\n");
    Ok(PtyOutput { text, exit_code, timed_out })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn child_sees_a_terminal() {
        let argv = ["sh", "-c", "test -t 1 && echo TTY; read x; echo \"got $x\"; exit 5"].map(String::from);
        let spec = |ms| ExecSpec { timeout: Duration::from_millis(ms), ..ExecSpec::new("", [""; 0]) };
        let o = run(&argv, "입력\n", &spec(10_000), &CancellationToken::new()).unwrap();
        assert!(o.text.contains("TTY") && o.text.contains("got 입력"), "{}", o.text);
        assert_eq!(o.exit_code, Some(5));
        let argv = ["sleep", "30"].map(String::from);
        let o = run(&argv, "", &spec(200), &CancellationToken::new()).unwrap();
        assert!(o.timed_out);
    }
}
