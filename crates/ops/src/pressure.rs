//! Conserve space on the daemon's data volume without changing retention policies.
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Pressure {
    Normal,
    Warn,
    Conserve,
    Critical,
}

impl Pressure {
    fn level(self, available: u64, total: u64) -> Self {
        const MIB: u64 = 1024 * 1024;
        // Missing or inconsistent information cannot establish a transition.
        if total == 0 || available > total {
            return self;
        }
        // Five percent of a large drive can still be plenty. Conversely a
        // tiny volume can run out of space well before it looks full.
        if available <= 64 * MIB || (available <= total / 20 && available <= 1024 * MIB) {
            Self::Critical
        } else if available <= 256 * MIB || (available <= total / 10 && available <= 4096 * MIB) {
            Self::Conserve
        } else if available <= total / 5 {
            Self::Warn
        } else {
            Self::Normal
        }
    }

    pub(crate) async fn sample(self, dir: PathBuf) -> Self {
        let r = tokio::task::spawn_blocking(move || healix_platform::host::disk_space(&dir)).await;
        let Ok(Ok((available, total))) = r else {
            tracing::debug!("data volume capacity unavailable");
            return self;
        };
        let level = self.level(available, total);
        if level != self {
            if level == Self::Normal {
                tracing::info!(available, total, "data volume recovered");
            } else {
                tracing::warn!(available, total, ?level, "data volume pressure");
            }
        }
        level
    }
}

#[cfg(test)]
mod tests {
    use super::Pressure::*;

    #[test]
    fn pressure_needs_a_valid_sample_and_resumes_after_recovery() {
        let mb = 1024 * 1024;
        assert_eq!(Normal.level(0, 0), Normal);
        assert_eq!(Normal.level(10, 1), Normal);
        assert_eq!(Normal.level(2_000 * mb, 10_000 * mb), Warn);
        assert_eq!(Warn.level(1_000 * mb, 10_000 * mb), Conserve);
        assert_eq!(Conserve.level(500 * mb, 10_000 * mb), Critical);
        assert_eq!(Critical.level(0, 0), Critical);
        assert_eq!(Critical.level(3_000 * mb, 10_000 * mb), Normal);
        assert_eq!(Normal.level(64 * mb, 128 * mb), Critical);
        assert_eq!(Normal.level(200 * mb, 512 * mb), Conserve);
        assert_eq!(Normal.level(40_000 * mb, 1_000_000 * mb), Warn);
    }
}
