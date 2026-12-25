//! What a command in the sandbox can really do, tried with real programs.
//! Where a system should have a sandbox and has none, these tests fail and say
//! so; they never pass without having run.
use healix_platform::ExecSpec;
use healix_platform::sandbox::{Limits, support};
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
#[tokio::test]
async fn without_a_sandbox_a_command_does_not_start() {
    assert!(support().is_err());
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x");
    let mut s = ExecSpec::new("cmd", ["/C", "echo x> x"]);
    s.cwd = Some(d.path().into());
    s.sandbox = Some(Limits { write: vec![d.path().into()], ..Default::default() });
    let e = s.run(&CancellationToken::new()).await.unwrap_err().to_string();
    assert!(e.contains("sandbox") && !f.exists(), "{e}");
    assert!(healix_platform::pty::run(&["cmd".into()], "", &s, &CancellationToken::new()).is_err());
}

#[cfg(unix)]
mod unix {
    use super::*;
    use healix_platform::{ExecOutput, ProcessManager};
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::time::Duration;

    struct Env {
        _dir: tempfile::TempDir,
        root: PathBuf,
        limits: Limits,
    }

    /// `ws` and `own/tmp` may be written, `own` belongs to the program.
    fn env() -> Env {
        if let Err(e) = support() {
            panic!("NOT RUN: there is no sandbox on this computer: {e}");
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for d in ["ws/src", "ws/free", "own/tmp", "own/skills", "other"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("own/key"), "SECRET").unwrap();
        std::fs::write(root.join("other/file"), "PUBLIC").unwrap();
        let limits = Limits {
            write: vec![root.join("ws")],
            private: vec![root.join("own/tmp")],
            own: vec![root.join("own")],
            read: vec![root.join("own/skills")],
            ..Default::default()
        };
        Env { _dir: dir, root, limits }
    }

    impl Env {
        fn spec(&self, script: &str) -> ExecSpec {
            let mut s = ExecSpec::new("sh", ["-c", script]);
            s.cwd = Some(self.root.join("ws"));
            s.timeout = Duration::from_secs(30);
            s.sandbox = Some(self.limits.clone());
            s
        }
        async fn sh(&self, script: &str) -> ExecOutput {
            self.spec(script).run(&CancellationToken::new()).await.unwrap()
        }
        async fn works(&self, script: &str) {
            let o = self.sh(script).await;
            assert!(o.success(), "{script}: {o:?}");
        }
        async fn fails(&self, script: &str) {
            let o = self.sh(script).await;
            assert!(!o.success(), "{script}: {o:?}");
        }
        fn read(&self, p: &str) -> String {
            std::fs::read_to_string(self.root.join(p)).unwrap_or_default()
        }
        /// Run `what` of [`inside`] in the sandbox, and say whether it worked.
        async fn inside(&self, what: &str, arg: &str) -> bool {
            let me = std::env::current_exe().unwrap();
            let mut s = ExecSpec::new(me.to_string_lossy(), ["unix::inside", "--exact", "--nocapture"]);
            s.env = vec![("SANDBOX_TRY".into(), what.into()), ("SANDBOX_ARG".into(), arg.into())];
            s.sandbox = Some(self.limits.clone());
            let o = s.run(&CancellationToken::new()).await.unwrap();
            let (yes, no) = (o.stdout.contains("RESULT true"), o.stdout.contains("RESULT false"));
            assert!(o.success() && yes != no, "{what}: {o:?}");
            yes
        }
    }

    /// Not a test by itself: what runs in the sandbox for those below.
    #[test]
    fn inside() {
        use std::os::unix::net::{UnixDatagram, UnixStream};
        let Ok(what) = std::env::var("SANDBOX_TRY") else { return };
        let arg = std::env::var("SANDBOX_ARG").unwrap();
        let ok = match what.as_str() {
            "tcp" => std::net::TcpStream::connect(&arg).is_ok(),
            "listen" => std::net::TcpListener::bind("127.0.0.1:0").is_ok(),
            "unix" => UnixStream::connect(&arg).is_ok(),
            "datagram" => UnixDatagram::pair().and_then(|(a, _)| a.send_to(b"x", &arg)).is_ok(),
            "pair" => UnixStream::pair().is_ok(),
            w => panic!("{w}"),
        };
        println!("RESULT {ok}");
    }

    #[tokio::test]
    async fn writing_only_where_it_is_allowed() {
        let e = env();
        e.works("echo a > new && mkdir d && mv new d/ && cat d/new && rm -r d").await;
        if cfg!(target_os = "linux") {
            e.works("echo a > new && ln new src/hard && cat src/hard").await;
        }
        e.works("echo t > ../own/tmp/t && cat ../own/tmp/t").await;
        std::fs::write(e.root.join("own/skills/s"), "echo run").unwrap();
        e.works("sh ../own/skills/s").await;
        e.fails("echo x > ../own/skills/s").await;
        e.works("cat ../other/file && ls / >/dev/null 2>/dev/null && head -c 1 /dev/urandom >/dev/null").await;
        for s in [
            "echo x > ../other/file",
            "echo x >> ../other/file",
            "echo x > ../other/new",
            "rm ../other/file",
            "mv ../other/file .",
            "mkdir ../other/d",
            "touch ../new",
            "ln -s ../other o && echo x > o/file",
        ] {
            e.fails(s).await;
        }
        assert_eq!(e.read("other/file"), "PUBLIC");
        assert_eq!(std::fs::read_dir(e.root.join("other")).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn the_files_of_the_program_are_closed() {
        let e = env();
        symlink(e.root.join("own/key"), e.root.join("ws/link")).unwrap();
        symlink(e.root.join("own"), e.root.join("ws/dir")).unwrap();
        for s in [
            "cat ../own/key",
            "cat link",
            "cat dir/key",
            "ln -s ../own d2; cat d2/key",
            "ln ../own/key hard && cat hard",
            "cp ../own/key copy",
            "mv ../own own2",
            "echo x > link",
            "echo x > ../own/new",
            "rm ../own/key",
        ] {
            let o = e.sh(s).await;
            assert!(!o.success() && !o.stdout.contains("SECRET"), "{s}: {o:?}");
        }
        assert_eq!(e.read("own/key"), "SECRET");
    }

    #[tokio::test]
    async fn a_workspace_that_contains_them() {
        let mut e = env();
        e.limits.write = vec![e.root.clone()];
        e.works("echo x > new && echo x > ../other/file").await;
        for s in ["cat ../own/key", "echo x > ../own/key", "mv ../own ../own2", "rm -rf ../own"] {
            e.fails(s).await;
        }
        assert_eq!(e.read("own/key"), "SECRET");
        // The price of it on Linux, which is told.
        let linux = cfg!(target_os = "linux");
        assert_eq!(e.limits.closed().contains(&e.root), linux);
        assert_eq!(e.sh("echo x > ../top").await.success(), !linux);
    }

    #[tokio::test]
    async fn what_a_person_excepts() {
        let mut e = env();
        std::fs::write(e.root.join("ws/src/.env"), "HIDDEN").unwrap();
        e.limits.no_read = vec![e.root.join("ws/src/.env"), e.root.join("other")];
        e.limits.no_write = vec![e.root.join("ws/keep"), e.root.join("ws/src/not/yet")];
        e.works("echo x > src/../../own/tmp/x").await;
        for s in [
            "cat src/.env",
            "mv src/.env x && cat x",
            "cp src/.env x",
            "cat ../other/file",
            "echo x > keep",
            "mkdir -p src/not && echo x > src/not/yet",
        ] {
            let o = e.sh(s).await;
            assert!(!o.success() && !o.stdout.contains("HIDDEN"), "{s}: {o:?}");
        }
        // Nor by another name for the next command.
        e.sh("mv src src2; ln src/.env x; mv src/.env y; mv ../ws ../ws2").await;
        e.fails("cat src2/.env x y").await;
        assert_eq!(e.read("ws/src/.env"), "HIDDEN");
        // What is open inside of something closed.
        e.limits.no_read = vec![e.root.clone()];
        e.works("echo x > free/y && cat free/y").await;
        e.fails("cat ../other/file").await;
        // Forbidden wins over allowed.
        e.limits.no_write = vec![e.root.clone()];
        e.fails("echo x > free/y").await;
    }

    #[tokio::test]
    async fn children_and_what_runs_in_the_background_stay_inside() {
        let e = env();
        let o = "../other";
        e.works(&format!(
            "sh -c 'echo x > {o}/a'; (echo x > {o}/b) & \
             (nohup sh -c 'sleep 0.3; echo x > {o}/c; echo y > late' >/dev/null 2>&1 &); wait; sleep 1; true"
        ))
        .await;
        assert_eq!(e.read("ws/late"), "y\n", "it did run");
        let m = ProcessManager::default();
        let spec = e.spec("echo x > started; echo x > ../other/d; cat ../own/key; echo end");
        let id = m.start(spec, "t", "s", 4).unwrap().id;
        for _ in 0..200 {
            if !m.status(&id).unwrap().running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let out = m.output(&id, 0).unwrap().0;
        assert!(out.contains("end") && !out.contains("SECRET"), "{out}");
        assert_eq!(e.read("ws/started"), "x\n");
        assert_eq!(std::fs::read_dir(e.root.join("other")).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn a_terminal_is_a_terminal_and_stays_inside() {
        let e = env();
        let script = "test -t 1 && echo TTY; echo direct > /dev/tty; read x; echo \"got $x\"; \
                      echo x > in; echo x > ../other/file; cat ../own/key; exit 5";
        let spec = e.spec("");
        let argv = ["sh", "-c", script].map(String::from);
        let run = move || healix_platform::pty::run(&argv, "hello\n", &spec, &CancellationToken::new());
        let o = tokio::task::spawn_blocking(run).await.unwrap().unwrap();
        assert!(["TTY", "direct", "got hello"].iter().all(|t| o.text.contains(t)), "{}", o.text);
        assert!(!o.text.contains("SECRET") && o.exit_code == Some(5), "{}", o.text);
        assert_eq!((e.read("ws/in"), e.read("other/file")), ("x\n".into(), "PUBLIC".into()));
    }

    #[tokio::test]
    async fn the_network_is_open_or_closed_as_a_whole() {
        let mut e = env();
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = tcp.local_addr().unwrap().to_string();
        // Short, because the names of sockets are limited.
        let short = tempfile::Builder::new().prefix("hx").tempdir_in("/tmp").unwrap();
        let (stream, datagram) = (short.path().join("s"), short.path().join("d"));
        let _s = std::os::unix::net::UnixListener::bind(&stream).unwrap();
        let _d = std::os::unix::net::UnixDatagram::bind(&datagram).unwrap();
        for network in [false, true] {
            e.limits.network = network;
            assert_eq!(e.inside("tcp", &addr).await, network);
            assert_eq!(e.inside("listen", "").await, network);
            // Programs that listen there could do things outside for the command.
            assert!(!e.inside("unix", &stream.to_string_lossy()).await, "network {network}");
            assert!(!e.inside("datagram", &datagram.to_string_lossy()).await, "network {network}");
            assert!(e.inside("pair", "").await, "network {network}");
        }
    }

    #[tokio::test]
    async fn this_program_is_out_of_reach() {
        let e = env();
        let me = std::process::id();
        if support().unwrap().signals {
            e.fails(&format!("kill -0 {me}")).await;
            e.works("sleep 9 & kill $!").await;
        } else {
            println!("NOT CHECKED: this kernel cannot keep signals inside (before Linux 6.12)");
        }
        if cfg!(target_os = "linux") {
            // What people type elsewhere.
            e.fails("cat < /dev/ptmx").await;
            // Its memory and variables have keys; the test must not print them.
            e.fails(&format!("head -c 1 /proc/{me}/environ >/dev/null")).await;
            e.works("head -c 1 /proc/self/environ >/dev/null").await;
            // The numbers of open files can be listed, but not used.
            use std::os::fd::AsRawFd;
            let secret = std::fs::File::open(e.root.join("own/key")).unwrap();
            let fd = format!("/proc/{me}/fd/{}", secret.as_raw_fd());
            assert_eq!(std::fs::read_to_string(&fd).unwrap(), "SECRET");
            e.fails(&format!("readlink {fd}")).await;
            e.fails(&format!("cat {fd}")).await;
            e.fails(&format!("cat /proc/{me}/root{}/other/file", e.root.display())).await;
        }
    }

    #[tokio::test]
    async fn exchanging_bytes_and_missing_programs() {
        let e = env();
        assert!(e.spec("cat ../own/key").exchange(b"", Some(99)).await.is_err());
        assert_eq!(e.spec("cat").exchange(b"abc", Some(99)).await.unwrap(), b"abc");
        let mut s = e.spec("");
        s.program = "no-such-program-xyz".into();
        let err = s.run(&CancellationToken::new()).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
    }
}
