//! Local IPC: Unix domain sockets and Windows named pipes.
use healix_core::{Paths, brand, sha256_hex};
use std::io::Result;
use tokio::io::{AsyncRead, AsyncWrite};

pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}
pub type Stream = Box<dyn Duplex>;

/// Who is at the other end, as reported by the operating system.
#[derive(Debug, Clone, Default)]
pub struct Peer {
    /// Unix account; `None` on Windows, where the pipe's access list decides.
    pub uid: Option<u32>,
    pub pid: Option<u32>,
}

/// Address unique to one data directory, so separate installations and tests
/// never meet.
pub fn address(paths: &Paths) -> String {
    if let Some(a) = brand::env("SOCKET") {
        return a;
    }
    let hash = &sha256_hex(paths.data_dir.to_string_lossy().as_bytes())[..16];
    if cfg!(windows) {
        return format!(r"\\.\pipe\{}-{hash}", brand::BIN_NAME);
    }
    let p = paths.runtime_dir.join("daemon.sock");
    // sun_path is limited to 108 bytes including the terminator, on macOS to 104.
    if p.as_os_str().len() < 100 {
        p.to_string_lossy().into_owned()
    } else {
        let user: String = crate::sys::username().chars().take(8).collect();
        std::env::temp_dir()
            .join(format!("{}-{user}-{hash}", brand::BIN_NAME))
            .join("d.sock")
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(unix)]
pub struct Listener {
    inner: tokio::net::UnixListener,
    path: String,
    others: Vec<u32>,
}

#[cfg(unix)]
impl Listener {
    /// The caller must hold the daemon lock, which makes removing a stale
    /// socket safe.
    ///
    /// `others` are accounts besides this one that may connect.
    pub fn bind(addr: &str, others: &[u32]) -> Result<Self> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        let path = std::path::Path::new(addr);
        if let Some(d) = path.parent() {
            if !d.exists() {
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d)?;
            }
            if d.metadata()?.uid() != nix::unistd::geteuid().as_raw() {
                return Err(std::io::Error::other(format!("{} belongs to another user", d.display())));
            }
        }
        let _ = std::fs::remove_file(path);
        let inner = tokio::net::UnixListener::bind(path)?;
        let shared = !others.is_empty();
        if let Some(d) = path.parent().filter(|_| shared) {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o711))?;
        }
        // Every connection is checked against the peer's account below.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(if shared { 0o666 } else { 0o600 }))?;
        Ok(Self { inner, path: addr.into(), others: others.to_vec() })
    }

    pub async fn accept(&mut self) -> Result<(Stream, Peer)> {
        loop {
            let (s, _) = self.inner.accept().await?;
            let cred = s.peer_cred()?;
            let peer = cred.uid();
            let me = nix::unistd::geteuid().as_raw();
            if peer == me || peer == 0 || self.others.contains(&peer) {
                let pid = cred.pid().and_then(|p| u32::try_from(p).ok());
                return Ok((Box::new(s), Peer { uid: Some(peer), pid }));
            }
            tracing::warn!(peer, "rejected IPC connection from another user");
        }
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(unix)]
pub async fn connect(addr: &str) -> Result<Stream> {
    Ok(Box::new(tokio::net::UnixStream::connect(addr).await?))
}

/// The same, only to a program of this account. The system says which one is at
/// the other end; the path alone could lead to another one in the next moment.
#[cfg(unix)]
pub async fn connect_own(addr: &str) -> Result<Stream> {
    let s = tokio::net::UnixStream::connect(addr).await?;
    if !crate::sys::same_user(s.peer_cred()?.uid()) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(Box::new(s))
}
/// Not known here: whose pipe it is has not been looked at.
#[cfg(not(unix))]
pub async fn connect_own(_: &str) -> Result<Stream> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
pub struct Listener {
    next: tokio::net::windows::named_pipe::NamedPipeServer,
    addr: String,
}

#[cfg(windows)]
impl Listener {
    /// The default pipe security descriptor gives write access only to the
    /// creating account, administrators and LocalSystem.
    pub fn bind(addr: &str, _others: &[u32]) -> Result<Self> {
        use tokio::net::windows::named_pipe::ServerOptions;
        let next = ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(addr)?;
        Ok(Self { next, addr: addr.into() })
    }

    pub async fn accept(&mut self) -> Result<(Stream, Peer)> {
        use tokio::net::windows::named_pipe::ServerOptions;
        self.next.connect().await?;
        let fresh = ServerOptions::new().reject_remote_clients(true).create(&self.addr)?;
        let s = std::mem::replace(&mut self.next, fresh);
        let mut pid = 0;
        // SAFETY: the handle belongs to `s` and `pid` is a valid out-pointer.
        let ok = unsafe {
            use std::os::windows::io::AsRawHandle;
            windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId(s.as_raw_handle(), &mut pid)
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((Box::new(s), Peer { uid: None, pid: Some(pid) }))
    }
}

#[cfg(windows)]
pub async fn connect(addr: &str) -> Result<Stream> {
    use tokio::net::windows::named_pipe::ClientOptions;
    const ERROR_PIPE_BUSY: i32 = 231;
    for _ in 0..50 {
        match ClientOptions::new().open(addr) {
            Ok(c) => return Ok(Box::new(c)),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::TimedOut.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn several_clients_exchange_data() {
        let d = tempfile::tempdir().unwrap();
        let addr = address(&Paths::under(d.path()));
        assert!(connect(&addr).await.is_err());
        let mut l = Listener::bind(&addr, &[]).unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut s, peer) = l.accept().await.unwrap();
                assert_eq!(peer.pid, Some(std::process::id()));
                tokio::spawn(async move {
                    let mut b = [0; 4];
                    s.read_exact(&mut b).await.unwrap();
                    s.write_all(&b).await.unwrap();
                    s.flush().await.unwrap();
                    let _ = s.read(&mut b).await;
                });
            }
        });
        for i in 0..3u8 {
            // Windows does not have the second one.
            let own = cfg!(unix) && i == 1;
            let mut c = if own { connect_own(&addr).await } else { connect(&addr).await }.unwrap();
            c.write_all(&[i; 4]).await.unwrap();
            let mut b = [0; 4];
            c.read_exact(&mut b).await.unwrap();
            assert_eq!(b, [i; 4]);
        }
        server.await.unwrap();
    }
}
