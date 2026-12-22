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
    /// `<PREFIX>_HOME` relocates everything; otherwise OS conventions apply.
    pub fn discover() -> anyhow::Result<Self> {
        if let Some(home) = brand::env("HOME") {
            return Ok(Self::under(Path::new(&home)));
        }
        Self::platform_default()
    }

    pub fn under(root: &Path) -> Self {
        let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            log_dir: root.join("logs"),
            runtime_dir: root.join("run"),
        }
    }

    #[cfg(windows)]
    fn platform_default() -> anyhow::Result<Self> {
        let app = var("APPDATA").ok_or_else(|| anyhow::anyhow!("APPDATA is not set"))?;
        let local = var("LOCALAPPDATA").unwrap_or_else(|| app.clone());
        let local = local.join(brand::BIN_NAME);
        Ok(Self {
            config_dir: app.join(brand::BIN_NAME),
            data_dir: local.join("data"),
            cache_dir: local.join("cache"),
            log_dir: local.join("logs"),
            runtime_dir: local.join("run"),
        })
    }

    #[cfg(not(windows))]
    fn platform_default() -> anyhow::Result<Self> {
        let home =
            var("HOME").ok_or_else(|| anyhow::anyhow!("HOME is not set; set {} instead", brand::env_name("HOME")))?;
        let pick = |xdg: &str, default: &str| var(xdg).unwrap_or_else(|| home.join(default)).join(brand::BIN_NAME);
        let state = pick("XDG_STATE_HOME", ".local/state");
        Ok(Self {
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

    /// Create every directory, private to the current user on Unix.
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
            #[cfg(unix)]
            if !existed {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
            let _ = existed;
        }
        Ok(())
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
