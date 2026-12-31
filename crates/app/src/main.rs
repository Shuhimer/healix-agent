mod admission;
mod chat;
mod cli;
mod connect;
mod daemon;
mod dash;
mod doctor;
mod events;
mod help;
mod import;
mod init;
mod local;
mod markdown;
mod ops;
mod pick;
mod run;
mod sessions;
mod show;
mod update;
mod view;
mod web;

use anyhow::Result;
use clap::{CommandFactory, FromArgMatches};
use cli::{Cli, Cmd, ConfigCmd, Op};
use connect::{App, Exit, exit};
use healix_core::brand;
use std::io::{IsTerminal, Write};

/// Deep futures and the command line parser of debug builds need more than the
/// 1 MiB that Windows gives the first thread.
const STACK: usize = 8 * 1024 * 1024;

// A report is observational. Closing its reader must not change the
// command's exit status or interrupt daemon cleanup. Retain other write
// failures until the command finishes, including buffered flush failures.
static OUTPUT_ERROR: std::sync::OnceLock<std::io::Error> = std::sync::OnceLock::new();

fn record_output(result: std::io::Result<()>) {
    if let Err(error) = result
        && error.kind() != std::io::ErrorKind::BrokenPipe
    {
        let _ = OUTPUT_ERROR.set(error);
    }
}

fn report(value: impl std::fmt::Display) {
    record_output(writeln!(std::io::stdout(), "{value}"));
}

fn main() {
    let code = match std::thread::Builder::new().name("main".into()).stack_size(STACK).spawn(start) {
        // It has already said what went wrong if it panicked.
        Ok(t) => t.join().unwrap_or(101),
        Err(e) => {
            eprintln!("error: {e}");
            exit::FAILED
        }
    };
    record_output(std::io::stdout().flush());
    if let Some(error) = OUTPUT_ERROR.get() {
        let _ = writeln!(std::io::stderr(), "{}: {error}", view::t("said.error"));
        if code == 0 {
            std::process::exit(exit::FAILED);
        }
    }
    std::process::exit(code);
}

fn start() -> i32 {
    #[cfg(windows)]
    windows_console();
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    // JSON is for programs and stays in English, words and all.
    let json = args.iter().take_while(|a| *a != "--").any(|a| a == "--json");
    let cli = match parse(&args, json) {
        Ok(c) => c,
        Err(e) if !e.use_stderr() => e.exit(),
        Err(mut e) => {
            let hint = help::hint(&mut e, &args).map(|h| format!("\n\n{h}")).unwrap_or_default();
            if json {
                let m = e.to_string();
                let m = format!("{}{hint}", m.trim_start_matches("error: ").trim_end());
                crate::report(serde_json::json!({"error": view::clean(&m), "code": exit::USAGE}));
                return exit::USAGE;
            }
            if let Some(m) = help::refusal(&e) {
                let _ = writeln!(std::io::stderr(), "{}: {}{hint}", view::t("said.error"), view::clean(&m));
            } else {
                let _ = e.print();
                let _ = write!(std::io::stderr(), "{}", if hint.is_empty() { hint } else { format!("{hint}\n") });
            }
            return exit::USAGE;
        }
    };
    let color = !cli.global.json
        && std::env::var("TERM").as_deref() != Ok("dumb")
        && !cli.global.no_color
        && std::env::var_os("NO_COLOR").is_none()
        && std::io::stdout().is_terminal();
    view::set_color(color);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(STACK).build();
    let code = match rt {
        Ok(rt) => {
            let r = if let Some(Cmd::Service { cmd }) = cli.cmd {
                App::load(cli.global).and_then(|app| daemon::service(&app, cmd))
            } else {
                rt.block_on(async { tokio::spawn(dispatch(cli)).await.map_err(anyhow::Error::from)? })
            };
            // Blocking readers of standard input must not delay the end.
            rt.shutdown_background();
            r
        }
        Err(e) => Err(e.into()),
    };
    code.unwrap_or_else(|e| {
        let m = view::clean(&healix_core::redact::redact(&format!("{e:#}")));
        let code = e.downcast_ref::<Exit>().map_or_else(
            || match e.downcast_ref::<healix_client::RpcError>() {
                Some(r) if r.code == healix_client::proto::code::LOST => exit::UNREACHABLE,
                _ => exit::FAILED,
            },
            |x| x.0,
        );
        if json {
            crate::report(serde_json::json!({"error": m, "code": code}));
        } else {
            let m = view::clean(&healix_core::redact::redact(&view::error(&e)));
            let _ = writeln!(std::io::stderr(), "{}: {m}", view::t("said.error"));
        }
        code
    })
}

/// The command line, worded in the language that the settings ask for.
fn parse(args: &[std::ffi::OsString], json: bool) -> Result<Cli, clap::Error> {
    let lang = if json { healix_core::Lang::En } else { connect::language(home_of(args)) };
    healix_core::i18n::set_screen(lang);
    let mut command = help::localized(Cli::command());
    let mut matches = command.try_get_matches_from_mut(args)?;
    let name = matches.subcommand_name().unwrap_or_default().to_string();
    let mut cli = Cli::from_arg_matches_mut(&mut matches)?;
    cli.settle(&name).map_err(|c| help::conflict(&command, c))?;
    Ok(cli)
}

/// `--home`, before the command line has been read.
fn home_of(args: &[std::ffi::OsString]) -> Option<std::path::PathBuf> {
    let mut all = args.iter();
    while let Some(a) = all.next() {
        if a == "--" {
            break;
        }
        if a == "--home" {
            return all.next().map(Into::into);
        }
        if let Some(v) = a.to_str().and_then(|a| a.strip_prefix("--home=")) {
            return Some(v.into());
        }
    }
    None
}

/// Let older consoles show UTF-8 and colors.
#[cfg(windows)]
fn windows_console() {
    healix_platform::sys::utf8_console();
    let _ = crossterm::ansi_support::supports_ansi();
}

/// `file`: daemon logs, rotated daily. Otherwise only standard error, when
/// asked for.
pub fn logging(app: &App, stderr: bool, file: bool) -> Result<()> {
    use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt, util::SubscriberInitExt};
    let c = &app.config.storage;
    let level = match app.global.verbose {
        0 => c.log_level.as_str(),
        1 => "debug",
        _ => "trace",
    };
    // The libraries write addresses, which can hold a key. We report what they return.
    let filter = || {
        EnvFilter::new(format!(
            "warn,healix_agent={level},healix_server={level},healix_ops={level},healix_platform={level},healix_providers={level},healix_client={level},healix={level},hyper=off,rmcp=off,tungstenite=off,tokio_tungstenite=off,rustls=off"
        ))
    };
    let to_file = if file {
        app.paths.ensure()?;
        let a = tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix(brand::BIN_NAME)
            .filename_suffix("log")
            .max_log_files(c.log_files.max(1))
            .build(&app.paths.log_dir)?;
        Some(tracing_subscriber::fmt::layer().json().with_writer(LogFile(a)).with_filter(filter()))
    } else {
        None
    };
    let to_err = stderr.then(|| {
        tracing_subscriber::fmt::layer()
            .with_ansi(std::io::stderr().is_terminal())
            .with_writer(|| Redacting(std::io::stderr()))
            .with_filter(filter())
    });
    tracing_subscriber::registry().with(to_file).with(to_err).try_init().ok();
    Ok(())
}
struct LogFile(tracing_appender::rolling::RollingFileAppender);
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogFile {
    type Writer = Redacting<tracing_appender::rolling::RollingWriter<'a>>;
    fn make_writer(&'a self) -> Self::Writer {
        Redacting(self.0.make_writer())
    }
}
/// The last line of defence: known secrets never reach a log.
struct Redacting<W: Write>(W);
impl<W: Write> Write for Redacting<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.write_all(healix_core::redact::redact(&String::from_utf8_lossy(b)).as_bytes())?;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

async fn dispatch(cli: Cli) -> Result<i32> {
    // Commands that must work without a valid configuration.
    if let Some(Cmd::Completions { shell }) = &cli.cmd {
        clap_complete::generate(*shell, &mut Cli::command(), brand::BIN_NAME, &mut std::io::stdout());
        return Ok(0);
    }
    let importing = matches!(&cli.cmd, Some(Cmd::Config { cmd: ConfigCmd::Import(_) }));
    let app = App::load_for(cli.global, importing)?;
    if !matches!(cli.cmd, Some(Cmd::Daemon { cmd: cli::DaemonCmd::Run { .. } })) && app.global.verbose > 0 {
        logging(&app, true, false)?;
    }
    let starts = matches!(cli.cmd, None | Some(Cmd::Run(_) | Cmd::Continue));
    let app = if starts { init::first(app).await? } else { app };
    match cli.cmd {
        None => update::around(&app, false, run::interactive(&app, cli.start)).await,
        Some(Cmd::Run(r)) => run::run(&app, r).await,
        Some(Cmd::Continue) => {
            let start = cli::Start { r#continue: true, ..cli.start };
            update::around(&app, false, run::interactive(&app, start)).await
        }
        Some(Cmd::Resume { session }) => {
            let start = cli::Start { resume: Some(session), ..cli.start };
            update::around(&app, false, run::interactive(&app, start)).await
        }
        Some(Cmd::Attach(a)) => update::around(&app, false, run::attach(&app, a)).await,
        Some(Cmd::Dashboard(d)) => update::around(&app, d.offline, dash::open(&app, &d)).await,
        Some(Cmd::Web(options)) => web::command(&app, options).await,
        Some(Cmd::Daemon { cmd }) => daemon::command(&app, cmd).await,
        Some(Cmd::Init(i)) => init::run(&app, i).await,
        Some(Cmd::Config { cmd }) => local::config(&app, cmd),
        Some(Cmd::Doctor { online, purpose }) => {
            let r = doctor::check_for(&app, online, purpose.as_deref()).await;
            app.say(&r, &doctor::text(&r));
            Ok(if r["ok"] == true { 0 } else { exit::FAILED })
        }
        Some(Cmd::Update { check, restart }) => update::command(&app, check, restart).await,
        Some(Cmd::Version) => {
            let v = serde_json::json!({"name": brand::DISPLAY_NAME, "version": brand::VERSION, "commit": option_env!("HEALIX_COMMIT").unwrap_or("unknown"),
                "target": format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS), "protocol": healix_client::proto::PROTOCOL,
                "schema": healix_storage::latest_version(), "config": healix_core::config::CONFIG_VERSION});
            let t = format!(
                "{} {} ({}, {}; protocol {}, schema {})",
                brand::DISPLAY_NAME,
                brand::VERSION,
                view::cell(&v["commit"]),
                view::cell(&v["target"]),
                v["protocol"],
                v["schema"]
            );
            app.say(&v, &t);
            Ok(0)
        }
        Some(Cmd::Provider { cmd }) => local::provider(&app, cmd).await,
        Some(Cmd::Model { cmd }) => local::model(&app, cmd),
        Some(Cmd::Skill { cmd }) => local::skill(&app, cmd).await,
        Some(Cmd::A2a { cmd }) => local::a2a(&app, cmd).await,
        Some(Cmd::Op(Op::Mcp {
            cmd:
                cmd @ (cli::McpCmd::Add { .. }
                | cli::McpCmd::Remove { .. }
                | cli::McpCmd::Login { .. }
                | cli::McpCmd::Logout { .. }),
        })) => {
            let (v, t) = local::mcp(&app, cmd).await?;
            app.say(&v, &t);
            Ok(0)
        }
        Some(Cmd::Remote { cmd }) => local::remote(&app, cmd).await,
        Some(Cmd::Data { cmd }) => local::data(&app, cmd).await,
        Some(Cmd::Bridge { start_daemon, embedded, .. }) => daemon::bridge(&app, start_daemon, embedded).await,
        Some(Cmd::Op(op)) => op_command(&app, op).await,
        Some(Cmd::Completions { .. } | Cmd::Service { .. }) => Ok(0),
    }
}

async fn op_command(app: &App, op: Op) -> Result<i32> {
    let conn = app.open("command").await?;
    let ask = |q: &str| {
        eprint!("{q} [y/N] ");
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).is_ok()
            && matches!(s.trim().to_lowercase().as_str(), "y" | "yes" | "예" | "네")
    };
    let write = |s: &str| {
        // A closed pipe, e.g. `| head`, ends the program quietly.
        if writeln!(std::io::stdout(), "{s}").is_err() {
            std::process::exit(0);
        }
    };
    let local = !matches!(conn.kind, connect::Kind::Remote(_));
    let place = if local { serde_json::json!({"workspace": std::env::current_dir()?}) } else { serde_json::json!({}) };
    let out = ops::Out {
        standalone_command: conn.kind == connect::Kind::Standalone,
        json: app.global.json,
        confirm: App::interactive().then_some(&ask),
        write: &write,
        show: None,
        place,
        lang: app.lang,
    };
    // A submission handles an interrupt itself until its outcome is known.
    let submitting = matches!(op, Op::Task { cmd: cli::TaskCmd::Submit { .. } });
    let r = tokio::select! {
        r = ops::exec(&conn.link, op, local, &out) => r,
        _ = tokio::signal::ctrl_c(), if !submitting => Ok(exit::INTERRUPTED),
    };
    conn.close().await;
    r
}
