//! Local IPC: Unix domain sockets and Windows named pipes.
use healix_core::{Paths, brand, sha256_hex};
use std::io::Result;
use tokio::io::{AsyncRead, AsyncWrite};

pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}
pub type Stream = Box<dyn Duplex>;

/// Address unique to one data directory, so separate installations and tests
/// never meet.
pub fn address(paths: &Paths) -> String {
    let hash = &sha256_hex(paths.data_dir.to_string_lossy().as_bytes())[..16];
    if cfg!(windows) {
        return format!(r"\\.\pipe\{}-{hash}", brand::BIN_NAME);
    }
    let p = paths.runtime_dir.join("daemon.sock");
    // sun_path is limited to 108 bytes including the terminator.
    if p.as_os_str().len() < 100 {
        p.to_string_lossy().into_owned()
    } else {
        let user = crate::sys::username();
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
}

#[cfg(unix)]
impl Listener {
    /// The caller must hold the daemon lock, which makes removing a stale
    /// socket safe.
    pub fn bind(addr: &str) -> Result<Self> {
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
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self { inner, path: addr.into() })
    }

    pub async fn accept(&mut self) -> Result<Stream> {
        loop {
            let (s, _) = self.inner.accept().await?;
            let peer = s.peer_cred()?.uid();
            let me = nix::unistd::geteuid().as_raw();
            if peer == me || peer == 0 {
                return Ok(Box::new(s));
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

#[cfg(windows)]
pub struct Listener {
    next: tokio::net::windows::named_pipe::NamedPipeServer,
    addr: String,
}

#[cfg(windows)]
impl Listener {
    /// The default pipe security descriptor gives write access only to the
    /// creating account, administrators and LocalSystem.
    pub fn bind(addr: &str) -> Result<Self> {
        use tokio::net::windows::named_pipe::ServerOptions;
        let next = ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(addr)?;
        Ok(Self { next, addr: addr.into() })
    }

    pub async fn accept(&mut self) -> Result<Stream> {
        use tokio::net::windows::named_pipe::ServerOptions;
        self.next.connect().await?;
        let fresh = ServerOptions::new().reject_remote_clients(true).create(&self.addr)?;
        Ok(Box::new(std::mem::replace(&mut self.next, fresh)))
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
        let mut l = Listener::bind(&addr).unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let mut s = l.accept().await.unwrap();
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
            let mut c = connect(&addr).await.unwrap();
            c.write_all(&[i; 4]).await.unwrap();
            let mut b = [0; 4];
            c.read_exact(&mut b).await.unwrap();
            assert_eq!(b, [i; 4]);
        }
        server.await.unwrap();
    }
}
