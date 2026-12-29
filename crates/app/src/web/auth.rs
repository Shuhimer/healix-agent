//! A bearer value only exists at the operator's terminal and in the browser.
//! The local issuer leaves a one-time verifier in private daemon state.
//!
//! A login has two halves. The browser sends the cookie to every port of this
//! host, so any program here can read it. The key is only in the answer to the
//! login and in the storage of the browser, which belongs to one origin.
//! Nothing opens without both.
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
const SESSIONS: usize = 32;
/// Wrong codes in a minute that are counted. More are told to wait.
const WRONG: usize = 8;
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

/// What the browser keeps of a login. Neither half is stored here.
pub(super) struct Granted {
    pub cookie: String,
    pub key: String,
}
#[derive(Debug, PartialEq)]
pub(super) enum Refused {
    Wrong,
    TooMany,
}
struct Login {
    key: String,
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
    /// Whether a browser is logged in. Unknown counts as yes.
    pub fn anybody(&self) -> bool {
        self.data.lock().map_or(true, |d| d.clients.values().any(|l| l.until > Instant::now()))
    }
    pub fn sweep(&self) {
        if let Ok(mut d) = self.data.lock() {
            self.active(&mut d);
        }
    }
    /// The digest of the code that is out, if this is that code and it still works.
    fn right(&self, d: &Data, code: &str) -> Option<String> {
        if code.len() != 64 {
            return None;
        }
        let ticket = read(&self.dir, "ticket")?;
        let mut parts = ticket.split_whitespace();
        let instance = parts.next()?;
        let until = parts.next()?.parse::<u64>().ok()?;
        let digest = parts.next()?;
        let time = now();
        let works = instance == d.epoch && until > time && until <= time + TTL && digest != d.last;
        (works && sha256_hex(code) == digest).then(|| digest.to_owned())
    }
    /// The code is compared before attempts are counted. Otherwise anybody who
    /// reaches the port could keep the person out with wrong ones.
    pub fn login(&self, code: &str, secure: bool) -> Result<Granted, Refused> {
        let mut d = self.data.lock().map_err(|_| Refused::Wrong)?;
        if !self.active(&mut d) {
            return Err(Refused::Wrong);
        }
        let Some(digest) = self.right(&d, code) else {
            d.failures.retain(|t| t.elapsed() < Duration::from_secs(60));
            if d.failures.len() >= WRONG {
                return Err(Refused::TooMany);
            }
            d.failures.push(Instant::now());
            return Err(Refused::Wrong);
        };
        d.last = digest;
        // Only the operator can have filled the table. The oldest login ends.
        while d.clients.len() >= SESSIONS {
            let Some(oldest) = d.clients.iter().min_by_key(|(_, l)| l.until).map(|(k, _)| k.clone()) else { break };
            d.clients.remove(&oldest);
        }
        let (token, key) = (random(), random());
        for secret in [&token, &key] {
            healix_core::redact::register(secret);
        }
        let login =
            Login { key: sha256_hex(&key), secure, until: Instant::now() + LIFE, stop: CancellationToken::new() };
        d.clients.insert(sha256_hex(&token), login);
        Ok(Granted { cookie: cookie(&token, secure, LIFE.as_secs()), key })
    }
    /// Only with the cookie and the key of the same login.
    pub fn session(&self, header: &str, key: &str, secure: bool) -> Option<CancellationToken> {
        let mut d = self.data.lock().ok()?;
        if !self.active(&mut d) {
            return None;
        }
        let client = d.clients.get(&value(header, secure)?)?;
        (client.secure == secure && client.key == sha256_hex(key)).then(|| client.stop.clone())
    }
    /// After [`Auth::session`] found it.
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

    fn new() -> (tempfile::TempDir, Auth) {
        let dir = tempfile::tempdir().unwrap();
        let a = Auth::new(dir.path().to_owned()).unwrap();
        (dir, a)
    }
    fn sign_in(a: &Auth, secure: bool) -> Granted {
        let epoch = read(&a.dir, "epoch").unwrap();
        a.login(&issue(&a.dir, &epoch).unwrap(), secure).ok().unwrap()
    }

    #[test]
    fn expiry_replay_and_revocation_close_existing_connections() {
        let (_dir, a) = new();
        let code = issue(&a.dir, &a.instance).unwrap();
        assert!(!read(&a.dir, "ticket").unwrap().contains(&code));
        write(&a.dir, "ticket", &format!("{} 1 {}", a.instance, sha256_hex(&code))).unwrap();
        assert!(a.login(&code, false).is_err());
        let code = issue(&a.dir, &a.instance).unwrap();
        let l = a.login(&code, true).ok().unwrap();
        assert!(l.cookie.contains("Secure"));
        assert!(a.login(&code, true).is_err());
        assert!(a.session(&l.cookie, &l.key, false).is_none());
        let old = a.session(&l.cookie, &l.key, true).unwrap();
        a.data.lock().unwrap().clients.values_mut().next().unwrap().until = Instant::now();
        a.sweep();
        assert!(old.is_cancelled() && a.session(&l.cookie, &l.key, true).is_none());
        let l = sign_in(&a, false);
        let existing = a.session(&l.cookie, &l.key, false).unwrap();
        let issued = issue(&a.dir, &a.instance).unwrap();
        let next = random();
        write(&a.dir, "epoch", &next).unwrap();
        a.sweep();
        assert!(existing.is_cancelled() && a.login(&issued, false).is_err());
        let l = sign_in(&a, false);
        let active = a.session(&l.cookie, &l.key, false).unwrap();
        assert!(a.logout(&l.cookie).contains("Max-Age=0") && active.is_cancelled());
    }

    #[test]
    fn both_halves_of_one_login_are_needed_and_neither_is_kept() {
        let (_dir, a) = new();
        let (one, two) = (sign_in(&a, false), sign_in(&a, false));
        assert!(a.session(&one.cookie, &one.key, false).is_some() && a.session(&two.cookie, &two.key, false).is_some());
        let token = value(&one.cookie, false).unwrap();
        for key in ["", "x", &two.key, &token, &sha256_hex(&one.key)] {
            assert!(a.session(&one.cookie, key, false).is_none(), "{key}");
        }
        assert!(!one.cookie.contains(&one.key));
        let d = a.data.lock().unwrap();
        assert!(d.clients.iter().all(|(k, l)| ![k, &l.key].contains(&&one.key)));
        let said = healix_core::redact::redact(&format!("{} {}", one.key, one.cookie));
        assert!(!said.contains(&one.key) && !said.contains(one.cookie.split(['=', ';']).nth(1).unwrap()), "{said}");
    }

    /// Wrong codes are bounded. They are no reason to refuse the right one:
    /// that let anybody who reaches the port keep the person out.
    #[test]
    fn a_login_cannot_be_guessed_without_a_bound() {
        let (_dir, a) = new();
        let code = issue(&a.dir, &a.instance).unwrap();
        for wrong in ["x", &"0".repeat(64)].into_iter().cycle().take(WRONG) {
            assert_eq!(a.login(wrong, false).err(), Some(Refused::Wrong));
        }
        for _ in 0..100 {
            assert_eq!(a.login("x", false).err(), Some(Refused::TooMany));
        }
        assert_eq!(a.data.lock().unwrap().failures.len(), WRONG);
        assert!(a.login(&code, false).is_ok());
        assert_eq!(a.login(&code, false).err(), Some(Refused::TooMany), "used");
    }

    #[test]
    fn a_right_code_works_however_many_have_signed_in() {
        let (_dir, a) = new();
        let first = sign_in(&a, false);
        let open = a.session(&first.cookie, &first.key, false).unwrap();
        for _ in 1..SESSIONS {
            sign_in(&a, false);
        }
        assert!(!open.is_cancelled());
        let last = sign_in(&a, false);
        assert!(open.is_cancelled(), "the oldest makes room");
        assert!(a.session(&last.cookie, &last.key, false).is_some());
        assert_eq!(a.data.lock().unwrap().clients.len(), SESSIONS);
    }
}
