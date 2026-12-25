use crate::brand;
use std::path::{Path, PathBuf};

/// Locations of all persistent files. User data never lives next to the
/// installed executable.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub log_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute())
}

impl Paths {
    /// `.healix` in the home directory, or what `<PREFIX>_HOME` says.
    pub fn discover() -> anyhow::Result<Self> {
        if let Some(home) = brand::env("HOME") {
            return Ok(Self::under(Path::new(&home)));
        }
        let home = if cfg!(windows) { var("USERPROFILE") } else { var("HOME") };
        let home = home.ok_or_else(|| {
            let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            anyhow::anyhow!("{name} is not set; set {} instead", brand::env_name("HOME"))
        })?;
        let root = home.join(format!(".{}", brand::BIN_NAME));
        Ok(match Self::before(&home) {
            Some(old) => adopt(old, &root),
            None => Self::under(&root),
        })
    }

    /// Everything in one directory, the settings at its top.
    pub fn under(root: &Path) -> Self {
        let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
        // Until 0.1.2 the settings were one level below.
        let config = root.join("config");
        Self {
            config_dir: if config.is_dir() { config } else { root.clone() },
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            log_dir: root.join("logs"),
            runtime_dir: root.join("run"),
        }
    }

    /// Where versions until 0.1.2 kept things without `<PREFIX>_HOME`.
    fn before(home: &Path) -> Option<Self> {
        if cfg!(windows) {
            let app = var("APPDATA")?.join(brand::BIN_NAME);
            let local = var("LOCALAPPDATA").map_or_else(|| app.clone(), |l| l.join(brand::BIN_NAME));
            return Some(Self {
                config_dir: app,
                data_dir: local.join("data"),
                cache_dir: local.join("cache"),
                log_dir: local.join("logs"),
                runtime_dir: local.join("run"),
            });
        }
        let pick = |xdg: &str, default: &str| var(xdg).unwrap_or_else(|| home.join(default)).join(brand::BIN_NAME);
        let state = pick("XDG_STATE_HOME", ".local/state");
        Some(Self {
            config_dir: pick("XDG_CONFIG_HOME", ".config"),
            data_dir: pick("XDG_DATA_HOME", ".local/share"),
            cache_dir: pick("XDG_CACHE_HOME", ".cache"),
            log_dir: state.join("logs"),
            runtime_dir: var("XDG_RUNTIME_DIR").map_or(state.join("run"), |r| r.join(brand::BIN_NAME)),
        })
    }

    /// Root used by a machine-wide service.
    pub fn system_root() -> PathBuf {
        if cfg!(windows) {
            var("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()).join(brand::BIN_NAME)
        } else {
            PathBuf::from("/var/lib").join(brand::BIN_NAME)
        }
    }

    pub fn config_file(&self) -> PathBuf {
        brand::env("CONFIG").map_or_else(|| self.config_dir.join("settings.json"), PathBuf::from)
    }
    pub fn database(&self) -> PathBuf {
        self.data_dir.join(format!("{}.db", brand::BIN_NAME))
    }
    pub fn artifacts(&self) -> PathBuf {
        self.data_dir.join("artifacts")
    }
    pub fn reports(&self) -> PathBuf {
        self.data_dir.join("reports")
    }
    /// Isolated git worktrees of sessions. The agent may write there.
    pub fn worktrees(&self) -> PathBuf {
        self.data_dir.join("worktrees")
    }
    pub fn backups(&self) -> PathBuf {
        self.data_dir.join("backups")
    }
    pub fn user_skills(&self) -> PathBuf {
        self.config_dir.join("skills")
    }
    pub fn daemon_lock(&self) -> PathBuf {
        self.data_dir.join("daemon.lock")
    }
    pub fn history(&self) -> PathBuf {
        self.data_dir.join("history.txt")
    }

    /// Create every directory, private to the current user on Unix. What is
    /// there is closed to others again: any program of the account can open it
    /// to them, also one in the sandbox. What a person gave a group stays.
    pub fn ensure(&self) -> std::io::Result<()> {
        for dir in [
            &self.config_dir,
            &self.data_dir,
            &self.cache_dir,
            &self.log_dir,
            &self.runtime_dir,
            &self.artifacts(),
            &self.reports(),
        ] {
            let existed = dir.exists();
            std::fs::create_dir_all(dir)
                .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", dir.display())))?;
            if !existed {
                private(dir);
            }
        }
        // Others may have to pass through the first one, to a shared socket,
        // and the directory of that is left to who opens it.
        close(&self.config_dir, 0o006);
        for p in [&self.data_dir, &self.cache_dir, &self.log_dir, &self.config_dir.join("settings.json")] {
            close(p, 0o007);
        }
        Ok(())
    }
}

/// A file with variables for a service, which a person may write before
/// anything else is there.
pub const ENVIRONMENT: &str = "environment";

/// Whether a directory is in use, and not only prepared with `ENVIRONMENT`.
fn used(root: &Path) -> bool {
    match std::fs::read_dir(root) {
        Ok(d) => d.into_iter().any(|e| e.map_or(true, |e| e.file_name() != ENVIRONMENT)),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Move what an earlier version left to `root`, once. Nothing is copied or
/// deleted. If it cannot be moved now, the old places stay in use.
fn adopt(old: Paths, root: &Path) -> Paths {
    let new = Paths::under(root);
    let there = |p: &Path| p.join("settings.json").exists() || p.join("config.toml").exists();
    if used(root) || !(there(&old.config_dir) || old.database().exists()) {
        return new;
    }
    // Git and stored sessions know worktrees by their full path.
    if std::fs::read_dir(old.worktrees()).is_ok_and(|mut d| d.next().is_some()) {
        return old;
    }
    // A daemon that runs keeps this locked.
    let lock = std::fs::File::open(old.daemon_lock());
    if lock.is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock))) {
        return old;
    }
    // A link stays, and what it leads to is replaced.
    let place = root;
    let resolved = if root.is_symlink() { root.canonicalize() } else { Ok(root.to_path_buf()) };
    let Ok(root) = resolved.as_deref() else { return old };
    // Two files with variables: only a person can tell which one is right.
    if root.join(ENVIRONMENT).exists() && old.config_dir.join(ENVIRONMENT).exists() {
        return old;
    }
    let stage = root.with_extension(format!("{}.tmp", std::process::id()));
    let aside = root.with_extension(format!("{}.old", std::process::id()));
    let moves = [
        (old.config_dir.clone(), stage.clone()),
        (old.data_dir.clone(), stage.join("data")),
        (old.log_dir.clone(), stage.join("logs")),
        (root.to_path_buf(), aside.clone()),
        (aside.join(ENVIRONMENT), stage.join(ENVIRONMENT)),
        (stage.clone(), root.to_path_buf()),
    ];
    let mut done: Vec<&(PathBuf, PathBuf)> = vec![];
    for m in &moves {
        if m.0.symlink_metadata().is_err() {
            continue;
        }
        let made = m.1.parent().map_or(Ok(()), std::fs::create_dir_all);
        if made.and_then(|()| std::fs::rename(&m.0, &m.1)).is_err() {
            for (from, to) in done.into_iter().rev() {
                let _ = std::fs::rename(to, from);
            }
            // Only if it is empty.
            let _ = std::fs::remove_dir(&stage);
            // Perhaps another process was faster.
            return if used(root) { Paths::under(place) } else { old };
        }
        done.push(m);
    }
    let _ = std::fs::remove_dir(&aside);
    private(root);
    Paths::under(place)
}

fn private(_dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(_dir, std::fs::Permissions::from_mode(0o700));
    }
}

/// Take these permissions away. Not through a link, whose target may be for
/// others as well, and only from what is this account's own: nothing else could
/// have been opened by one of its programs.
pub fn close(_p: &Path, _bits: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let Ok(m) = std::fs::symlink_metadata(_p) else { return };
        if m.uid() != nix::unistd::geteuid().as_raw() {
            return;
        }
        let mode = m.permissions().mode() & 0o7777;
        if !m.is_symlink() && mode & _bits != 0 {
            let _ = std::fs::set_permissions(_p, std::fs::Permissions::from_mode(mode & !_bits));
        }
    }
}

/// Replace a file atomically, readable only by its owner on Unix.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut o = std::fs::OpenOptions::new();
    o.create(true).write(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every program of the account can change the permissions of its files.
    #[cfg(unix)]
    #[test]
    fn what_was_opened_to_others_is_closed_at_the_start() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = Paths::under(&d.path().join("home"));
        p.ensure().unwrap();
        let settings = p.config_dir.join("settings.json");
        std::fs::write(&settings, "{}").unwrap();
        let theirs = d.path().join("theirs");
        std::fs::write(&theirs, "").unwrap();
        let set = |p: &Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        for f in [&p.config_dir, &p.data_dir, &p.cache_dir, &p.log_dir, &p.runtime_dir, &settings, &theirs] {
            set(f, 0o777);
        }
        p.ensure().unwrap();
        assert_eq!([&p.data_dir, &p.cache_dir, &p.log_dir].map(|d| mode(d)), [0o770; 3], "a group stays");
        assert_eq!((mode(&settings), mode(&p.config_dir), mode(&p.runtime_dir)), (0o770, 0o771, 0o777));
        // Only root can give a file away, and only root could close it then.
        if nix::unistd::geteuid().is_root() {
            set(&p.log_dir, 0o755);
            std::os::unix::fs::chown(&p.log_dir, Some(12345), None).unwrap();
            p.ensure().unwrap();
            assert_eq!(mode(&p.log_dir), 0o755, "it belongs to somebody else");
        }
        std::fs::remove_file(&settings).unwrap();
        std::os::unix::fs::symlink(&theirs, &settings).unwrap();
        p.ensure().unwrap();
        assert_eq!(mode(&theirs), 0o777, "a link leads to something else");
    }

    #[test]
    fn what_an_earlier_version_left_moves_once() {
        let d = tempfile::tempdir().unwrap();
        let at = |p: &str| d.path().join(p);
        let old = Paths {
            config_dir: at("c"),
            data_dir: at("s/data"),
            cache_dir: at("cache"),
            log_dir: at("s/logs"),
            runtime_dir: at("r"),
        };
        let root = at("home/.healix");
        let put = |p: PathBuf| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        };
        // Nothing there: the new place, and nothing is made.
        assert_eq!(adopt(old.clone(), &root).config_dir, root);
        assert!(!root.exists());
        put(old.config_file());
        put(old.config_dir.join("skills/a/SKILL.md"));
        put(old.database());
        // While a daemon runs or worktrees exist everything stays.
        let lock = std::fs::File::create(old.daemon_lock()).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(adopt(old.clone(), &root).config_dir, old.config_dir);
        drop(lock);
        std::fs::create_dir_all(old.worktrees().join("w")).unwrap();
        assert_eq!(adopt(old.clone(), &root).config_dir, old.config_dir);
        std::fs::remove_dir(old.worktrees().join("w")).unwrap();
        // If one of the moves fails, those before it are taken back.
        std::fs::create_dir_all(old.config_dir.join("data/in-the-way")).unwrap();
        assert_eq!(adopt(old.clone(), &root).config_dir, old.config_dir);
        assert!(old.config_file().exists() && old.database().exists() && !root.exists());
        std::fs::remove_dir_all(old.config_dir.join("data")).unwrap();

        // A file with variables is not an installation, and comes along.
        put(root.join(ENVIRONMENT));
        put(old.config_dir.join(ENVIRONMENT));
        assert_eq!(adopt(old.clone(), &root).config_dir, old.config_dir);
        std::fs::remove_file(old.config_dir.join(ENVIRONMENT)).unwrap();
        std::fs::create_dir_all(old.config_dir.join("logs/in-the-way")).unwrap();
        put(old.log_dir.join("x"));
        assert_eq!(adopt(old.clone(), &root).config_dir, old.config_dir);
        assert!(root.join(ENVIRONMENT).exists() && old.database().exists());
        std::fs::remove_dir_all(old.config_dir.join("logs")).unwrap();

        let new = adopt(old.clone(), &root);
        assert_eq!(new.config_file(), root.join("settings.json"));
        assert!(root.join(ENVIRONMENT).exists());
        assert_eq!(std::fs::read_dir(d.path().join("home")).unwrap().count(), 1, "nothing is left beside it");
        assert!(new.config_file().exists() && new.database().exists() && new.user_skills().join("a").exists());
        assert!(!old.config_dir.exists() && !old.data_dir.exists());
        // What appears in the old place later is left alone.
        put(old.config_file());
        assert_eq!(adopt(old, &root).config_dir, root);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_an_empty_directory_stays_a_link() {
        let d = tempfile::tempdir().unwrap();
        let at = |p: &str| d.path().join(p);
        let old = Paths {
            config_dir: at("c"),
            data_dir: at("s/data"),
            cache_dir: at("cache"),
            log_dir: at("s/logs"),
            runtime_dir: at("r"),
        };
        std::fs::create_dir_all(&old.config_dir).unwrap();
        std::fs::write(old.config_file(), "x").unwrap();
        let root = at(".healix");
        // It leads nowhere now, perhaps to a disk that is not there.
        std::os::unix::fs::symlink(at("disk/healix"), &root).unwrap();
        assert_eq!(adopt(old.clone(), &root).config_dir, old.config_dir);
        std::fs::create_dir_all(at("disk/healix")).unwrap();
        std::fs::write(at("disk/healix").join(ENVIRONMENT), "A=1").unwrap();
        assert_eq!(adopt(old, &root).config_dir, root);
        assert!(root.is_symlink() && !at("c").exists());
        assert!(at("disk/healix/settings.json").exists() && at("disk/healix").join(ENVIRONMENT).exists());
        assert_eq!(std::fs::read_dir(at("disk")).unwrap().count(), 1);
    }

    #[test]
    fn a_directory_of_an_earlier_version_keeps_its_layout() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(Paths::under(d.path()).config_dir, d.path());
        std::fs::create_dir(d.path().join("config")).unwrap();
        assert_eq!(Paths::under(d.path()).config_dir, d.path().join("config"));
    }
}
