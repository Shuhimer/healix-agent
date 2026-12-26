//! A bearer value only exists at the operator's terminal and in the browser.
//! The local issuer leaves a one-time verifier in private daemon state.
use super::*;
use healix_core::sha256_hex;
use std::{
    collections::HashMap,
    io::{Read, Write},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;

const TTL: u64 = 120;
const LIFE: Duration = Duration::from_secs(3600);
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}
pub(super) fn random() -> String {
    sha256_hex(rand::random::<[u8; 32]>())
}
fn cookie(s: &str, secure: bool, age: u64) -> String {
    let (name, flag) = if secure { ("__Host-healix", "; Secure") } else { ("healix", "") };
    format!("{name}={s}; Path=/; HttpOnly; SameSite=Strict; Max-Age={age}{flag}")
}
fn value(header: &str, secure: bool) -> Option<String> {
    let name = if secure { "__Host-healix=" } else { "healix=" };
    let mut items = header.split(';').filter_map(|s| s.trim().strip_prefix(name));
    let v = items.next()?;
    (v.len() == 64 && items.next().is_none()).then(|| sha256_hex(v))
}
pub(super) fn write(dir: &Path, name: &str, text: &str) -> Result<()> {
    let mut f = sys::private_log(dir, name.as_ref(), true)?;
    f.set_len(0)?;
    f.write_all(text.as_bytes())?;
    Ok(())
}
pub(super) fn read(dir: &Path, name: &str) -> Option<String> {
    let f = sys::private_log(dir, name.as_ref(), false).ok()?;
    let mut text = String::new();
    f.take(4096).read_to_string(&mut text).ok()?;
    Some(text)
}
pub(super) fn issue(dir: &Path, instance: &str) -> Result<String> {
    let code = random();
    let digest = sha256_hex(&code);
    write(dir, "ticket", &format!("{instance} {} {digest}", now() + TTL))?;
    Ok(code)
}

struct Login {
    secure: bool,
    until: Instant,
    stop: CancellationToken,
}
impl Drop for Login {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
#[derive(Default)]
struct Data {
    clients: HashMap<String, Login>,
    failures: Vec<Instant>,
    last: String,
    epoch: String,
}
pub(super) struct Auth {
    pub dir: PathBuf,
    pub instance: String,
    data: Mutex<Data>,
}
impl Auth {
    pub fn new(dir: PathBuf) -> Result<Self> {
        let instance = random();
        write(&dir, "epoch", &instance)?;
        Ok(Self { dir, instance, data: Mutex::default() })
    }
    fn active(&self, d: &mut Data) -> bool {
        d.clients.retain(|_, client| client.until > Instant::now());
        let Some(epoch) = read(&self.dir, "epoch").filter(|s| s.len() == 64) else {
            d.clients.clear();
            return false;
        };
        if epoch != d.epoch {
            d.clients.clear();
            d.epoch = epoch;
        }
        true
    }
    pub fn sweep(&self) {
        if let Ok(mut d) = self.data.lock() {
            self.active(&mut d);
        }
    }
    pub fn login(&self, code: &str, secure: bool) -> Option<String> {
        let mut d = self.data.lock().ok()?;
        if !self.active(&mut d) {
            return None;
        }
        d.failures.retain(|t| t.elapsed() < Duration::from_secs(60));
        if d.failures.len() >= 8 || d.clients.len() >= 32 {
            return None;
        }
        d.failures.push(Instant::now());
        if code.len() != 64 {
            return None;
        }
        let ticket = read(&self.dir, "ticket")?;
        let mut parts = ticket.split_whitespace();
        let instance = parts.next()?;
        let until = parts.next()?.parse::<u64>().ok()?;
        let digest = parts.next()?;
        let time = now();
        if instance != d.epoch || until <= time || until > time + TTL || digest == d.last || sha256_hex(code) != digest
        {
            return None;
        }
        d.last = digest.to_string();
        let token = random();
        d.clients
            .insert(sha256_hex(&token), Login { secure, until: Instant::now() + LIFE, stop: CancellationToken::new() });
        Some(cookie(&token, secure, LIFE.as_secs()))
    }
    pub fn session(&self, header: &str, secure: bool) -> Option<CancellationToken> {
        let mut d = self.data.lock().ok()?;
        if !self.active(&mut d) {
            return None;
        }
        let client = d.clients.get(&value(header, secure)?)?;
        (client.secure == secure).then(|| client.stop.clone())
    }
    pub fn logout(&self, header: &str) -> String {
        for secure in [true, false] {
            if let Some(k) = value(header, secure)
                && let Ok(mut d) = self.data.lock()
                && d.clients.remove(&k).is_some()
            {
                return cookie("", secure, 0);
            }
        }
        cookie("", false, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_replay_and_revocation_close_existing_connections() {
        let dir = tempfile::tempdir().unwrap();
        let a = Auth::new(dir.path().to_owned()).unwrap();
        let code = issue(&a.dir, &a.instance).unwrap();
        assert!(!read(&a.dir, "ticket").unwrap().contains(&code));
        write(&a.dir, "ticket", &format!("{} 1 {}", a.instance, sha256_hex(&code))).unwrap();
        assert!(a.login(&code, false).is_none());
        let code = issue(&a.dir, &a.instance).unwrap();
        let cookie = a.login(&code, true).unwrap();
        assert!(cookie.contains("Secure"));
        assert!(a.login(&code, true).is_none());
        assert!(a.session(&cookie, false).is_none());
        let old = a.session(&cookie, true).unwrap();
        a.data.lock().unwrap().clients.values_mut().next().unwrap().until = Instant::now();
        a.sweep();
        assert!(old.is_cancelled() && a.session(&cookie, true).is_none());
        let code = issue(&a.dir, &a.instance).unwrap();
        let cookie = a.login(&code, false).unwrap();
        let existing = a.session(&cookie, false).unwrap();
        let issued = issue(&a.dir, &a.instance).unwrap();
        let next = random();
        write(&a.dir, "epoch", &next).unwrap();
        a.sweep();
        assert!(existing.is_cancelled() && a.login(&issued, false).is_none());
        let cookie = a.login(&issue(&a.dir, &next).unwrap(), false).unwrap();
        let active = a.session(&cookie, false).unwrap();
        assert!(a.logout(&cookie).contains("Max-Age=0") && active.is_cancelled());
    }

    #[test]
    fn a_login_cannot_be_guessed_without_a_bound() {
        let dir = tempfile::tempdir().unwrap();
        let a = Auth::new(dir.path().to_owned()).unwrap();
        let code = issue(&a.dir, &a.instance).unwrap();
        for _ in 0..8 {
            assert!(a.login("x", false).is_none());
        }
        assert!(a.login(&code, false).is_none());
    }
}
