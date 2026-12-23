//! Servers and agents elsewhere that the operator has registered.
//!
//! Unlike other settings these take effect without a restart: what a person
//! adds is there with the next prompt. The agent cannot write this file.
use healix_core::Config;
use healix_core::config::{A2aConfig, McpServerConfig};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

type Stamp = Option<(SystemTime, u64)>;

#[derive(Default)]
pub struct Registered {
    pub mcp: BTreeMap<String, McpServerConfig>,
    pub a2a: BTreeMap<String, A2aConfig>,
    /// Variables that hold credentials, kept from other programs.
    pub secret_env: Vec<String>,
}

impl Registered {
    fn of(c: &Config) -> Arc<Self> {
        Arc::new(Self { mcp: c.mcp.clone(), a2a: c.a2a.clone(), secret_env: c.secret_env_names() })
    }
}

pub struct External {
    file: PathBuf,
    state: Mutex<(Stamp, Arc<Registered>)>,
}

impl External {
    pub fn new(config: &Config, file: PathBuf) -> Self {
        let stamp = Self::stamp(&file);
        Self { file, state: Mutex::new((stamp, Registered::of(config))) }
    }

    fn stamp(file: &Path) -> Stamp {
        file.metadata().ok().and_then(|m| Some((m.modified().ok()?, m.len())))
    }

    /// As the file says now. A file with an error changes nothing.
    pub fn current(&self) -> Arc<Registered> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let stamp = Self::stamp(&self.file);
        if stamp != s.0 && stamp.is_some() {
            s.0 = stamp;
            match Config::load(&self.file) {
                Ok(c) if c.validate().is_empty() => s.1 = Registered::of(&c),
                Ok(c) => tracing::warn!("{} is not used: {}", self.file.display(), c.validate().join("; ")),
                Err(e) => tracing::warn!("{e}"),
            }
        }
        s.1.clone()
    }
}
