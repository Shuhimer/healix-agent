//! One authenticated browser socket maps to one session protocol connection.
//! No requests are replayed when either side of the connection goes away.
use super::{Gateway, auth::Refused};
use futures::{SinkExt, StreamExt};
use healix_client::proto;
use healix_platform::ipc::Stream;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::{HeaderMap, Method, Request, Response, StatusCode, header, service::service_fn};
use hyper_util::rt::TokioIo;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    convert::Infallible,
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::create_response_with_body,
    protocol::{Role, WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

/// Open sockets of people who signed in.
const CLIENTS: usize = 32;
/// Connections of which nobody knows yet whose they are. A page takes six at a time.
const STRANGERS: usize = 32;
const PER_PEER: usize = 16;
/// What the browser offers for its socket, and what it is answered with. The
/// key follows as a second one, because a page cannot set another header there.
const PROTOCOL: &str = "healix";
const KEY_HEADER: &str = "x-healix-key";
const DEADLINE: Duration = Duration::from_secs(10);
const MAX_TEXT: usize = proto::MAX_FRAME - 1;
type Reply = Response<Full<Bytes>>;

pub(super) fn tls(cert: &Path, key: &Path) -> anyhow::Result<TlsAcceptor> {
    let certs = CertificateDer::pem_file_iter(cert)?.collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(key)?;
    healix_providers::ensure_tls();
    let provider = rustls::crypto::CryptoProvider::get_default()
        .ok_or(std::io::ErrorKind::Unsupported)
        .map_err(std::io::Error::from)?;
    let config = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

pub(super) async fn serve(
    listener: TcpListener,
    state: Arc<Gateway>,
    tls: Option<TlsAcceptor>,
    stop: CancellationToken,
) {
    let clients = Arc::new(Semaphore::new(CLIENTS));
    let strangers = Arc::new(Strangers::default());
    loop {
        let (socket, peer) = tokio::select! {
            _ = stop.cancelled() => break,
            result = listener.accept() => match result {
                Ok(pair) => pair,
                Err(_) => { tokio::time::sleep(Duration::from_millis(100)).await; continue; }
            }
        };
        let shared = state.proxies().contains(&peer.ip());
        let place = strangers.admit(peer.ip(), if shared { STRANGERS } else { PER_PEER }).await;
        let gone = place.gone.clone();
        let client = Client {
            state: state.clone(),
            peer: peer.ip(),
            stop: stop.clone(),
            clients: clients.clone(),
            _place: Arc::new(place),
        };
        let tls = tls.clone();
        let shutdown = stop.clone();
        tokio::spawn(async move {
            let request = async move {
                if let Some(tls) = tls {
                    if let Ok(s) = tls.accept(socket).await {
                        http(s, client).await;
                    }
                } else {
                    http(socket, client).await;
                }
            };
            tokio::select! {
                _ = shutdown.cancelled() => {}
                _ = gone.cancelled() => {}
                _ = timeout(DEADLINE, request) => {}
            }
        });
    }
}

/// Connections that have not shown a login. A new one takes the place of the
/// oldest when there is none left, first among those of its own address: a
/// request takes moments, so the oldest is one that says nothing. Refusing the
/// new one instead would let a few silent connections keep everybody out, and
/// on this machine all programs share one address.
struct Strangers {
    places: Arc<Semaphore>,
    waiting: Mutex<VecDeque<(IpAddr, CancellationToken)>>,
}
impl Default for Strangers {
    fn default() -> Self {
        Self { places: Arc::new(Semaphore::new(STRANGERS)), waiting: Mutex::default() }
    }
}
impl Strangers {
    async fn admit(self: &Arc<Self>, ip: IpAddr, most: usize) -> Place {
        let gone = CancellationToken::new();
        {
            let mut w = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let own = w.iter().filter(|(a, _)| *a == ip).count() >= most;
            if own || w.len() >= STRANGERS {
                let oldest = w.iter().position(|(a, _)| !own || *a == ip);
                if let Some((_, old)) = oldest.and_then(|i| w.remove(i)) {
                    old.cancel();
                }
            }
            w.push_back((ip, gone.clone()));
        }
        // The one that was told to go may still hold its socket for a moment.
        let permit = self.places.clone().acquire_owned().await.ok();
        Place { gone, all: self.clone(), _permit: permit }
    }
}
struct Place {
    gone: CancellationToken,
    all: Arc<Strangers>,
    _permit: Option<OwnedSemaphorePermit>,
}
impl Drop for Place {
    fn drop(&mut self) {
        // Nothing else cancels it once it has left the list.
        self.gone.cancel();
        self.all.waiting.lock().unwrap_or_else(PoisonError::into_inner).retain(|(_, t)| !t.is_cancelled());
    }
}

// TLS, HTTP and the answer to an upgrade keep one place among the strangers.
// The outer deadline bounds slow headers and bodies. A socket that showed a
// login has a permit of `clients` instead, also while waiting for the daemon.
#[derive(Clone)]
struct Client {
    state: Arc<Gateway>,
    peer: IpAddr,
    stop: CancellationToken,
    clients: Arc<Semaphore>,
    _place: Arc<Place>,
}

async fn http(io: impl AsyncRead + AsyncWrite + Unpin + Send + 'static, client: Client) {
    let service = service_fn(move |req| {
        let client = client.clone();
        async move {
            let mut reply = dispatch(req, client).await;
            let h = reply.headers_mut();
            h.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
            h.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
            h.insert(header::X_FRAME_OPTIONS, header::HeaderValue::from_static("DENY"));
            h.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
            h.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(
                "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; object-src 'none'"
            ));
            Ok::<_, Infallible>(reply)
        }
    });
    let _ = http1::Builder::new()
        .header_read_timeout(None)
        .keep_alive(false)
        .max_headers(64)
        .max_buf_size(16 * 1024)
        .serve_connection(TokioIo::new(io), service)
        .with_upgrades()
        .await;
}

fn one<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = h.get_all(name).iter();
    let text = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(text)
}

/// The key in the protocols that a browser offers: ours and the key, once each.
fn offered(h: &HeaderMap) -> Option<&str> {
    let mut all = one(h, "sec-websocket-protocol")?.split(',').map(str::trim);
    let (name, key) = (all.next()?, all.next()?);
    (name == PROTOCOL && all.next().is_none()).then_some(())?;
    key.strip_prefix(PROTOCOL)?.strip_prefix(".key.")
}

// Match the actual TCP target before considering any forwarded authority.
// A proxy must replace (not append) Host, X-Forwarded-Proto and X-Forwarded-Host.
fn check(
    h: &HeaderMap,
    local: &str,
    hosts: &[String],
    tls: bool,
    ip: IpAddr,
    proxies: &[IpAddr],
    required: bool,
) -> Option<bool> {
    let host = one(h, "host")?;
    let allowed = |s: &str| hosts.iter().any(|a| s.eq_ignore_ascii_case(a));
    let matches = |s: &str| host.eq_ignore_ascii_case(s);
    let local_match = matches(local) || local.strip_suffix(if tls { ":443" } else { ":80" }).is_some_and(matches);
    if !local_match && !allowed(host) {
        return None;
    }
    let (target, secure) = if h.contains_key("x-forwarded-host") || h.contains_key("x-forwarded-proto") {
        if !proxies.contains(&ip) || one(h, "x-forwarded-proto")? != "https" {
            return None;
        }
        let target = if h.contains_key("x-forwarded-host") { one(h, "x-forwarded-host")? } else { host };
        if !allowed(target) || (!local_match && !matches(target)) {
            return None;
        }
        (target, true)
    } else {
        if !tls && (!proxies.is_empty() || !local_match) {
            return None;
        }
        (host, tls)
    };
    if required || h.contains_key("origin") {
        let scheme = if secure { "https" } else { "http" };
        if !one(h, "origin")?.eq_ignore_ascii_case(&format!("{scheme}://{target}")) {
            return None;
        }
    }
    Some(secure)
}

fn empty(status: StatusCode) -> Reply {
    let mut reply = Response::new(Full::default());
    *reply.status_mut() = status;
    reply
}

fn cookie(value: &str) -> Reply {
    let Ok(mut header) = header::HeaderValue::from_str(value) else {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    };
    header.set_sensitive(true);
    let mut reply = empty(StatusCode::NO_CONTENT);
    reply.headers_mut().insert(header::SET_COOKIE, header);
    reply
}

/// Closing before all of the request has come can take the answer away from
/// the other side, so a small body is read first.
async fn refuse(req: Request<Incoming>, status: StatusCode) -> Reply {
    let _ = Limited::new(req.into_body(), 256).collect().await;
    empty(status)
}

async fn dispatch(mut req: Request<Incoming>, client: Client) -> Reply {
    let state = &client.state;
    let path = req.uri().path();
    if req.uri().authority().is_some() || req.uri().query().is_some() {
        return refuse(req, StatusCode::BAD_REQUEST).await;
    }
    let Some(secure) = check(
        req.headers(),
        state.authority(),
        state.hosts(),
        state.secure(),
        client.peer,
        state.proxies(),
        req.method() != Method::GET || path == "/ws",
    ) else {
        return refuse(req, StatusCode::FORBIDDEN).await;
    };
    match (req.method(), path) {
        (&Method::POST, "/login") => {
            let Ok(body) = Limited::new(req.into_body(), 256).collect().await else {
                return empty(StatusCode::PAYLOAD_TOO_LARGE);
            };
            let bytes = body.to_bytes();
            let login = match std::str::from_utf8(&bytes).map(|code| state.login(code, secure)) {
                Ok(Ok(login)) => login,
                Ok(Err(Refused::TooMany)) => return empty(StatusCode::TOO_MANY_REQUESTS),
                _ => return empty(StatusCode::UNAUTHORIZED),
            };
            let mut reply = cookie(&login.cookie);
            if reply.status() == StatusCode::NO_CONTENT {
                *reply.status_mut() = StatusCode::OK;
                reply.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("text/plain"));
                *reply.body_mut() = Full::from(login.key);
            }
            reply
        }
        // Whether a login still works. A page is not told why its socket was refused.
        (&Method::POST, "/session" | "/logout") => {
            let h = req.headers();
            let Some(value) = one(h, "cookie") else { return empty(StatusCode::UNAUTHORIZED) };
            if one(h, KEY_HEADER).and_then(|key| state.session(value, key, secure)).is_none() {
                return empty(StatusCode::UNAUTHORIZED);
            }
            if path == "/session" { empty(StatusCode::NO_CONTENT) } else { cookie(&state.logout(value)) }
        }
        (&Method::GET, "/ws") => {
            let h = req.headers();
            let login = one(h, "cookie").zip(offered(h)).and_then(|(v, key)| state.session(v, key, secure));
            let Some(expiry) = login else {
                return empty(StatusCode::UNAUTHORIZED);
            };
            let Ok(mut reply) = create_response_with_body(&req, Full::default) else {
                return empty(StatusCode::BAD_REQUEST);
            };
            let Ok(permit) = client.clients.clone().try_acquire_owned() else {
                return empty(StatusCode::SERVICE_UNAVAILABLE);
            };
            // Never the key: an answer is easier to log than a request.
            reply.headers_mut().insert(header::SEC_WEBSOCKET_PROTOCOL, header::HeaderValue::from_static(PROTOCOL));
            let upgrade = hyper::upgrade::on(&mut req);
            // Without its place among the strangers, which is free after the answer.
            let Client { state, stop, .. } = client;
            tokio::spawn(async move {
                let connect = async {
                    let socket = upgrade.await.ok()?;
                    let server = state.open().await.ok()?;
                    Some((TokioIo::new(socket), server))
                };
                let transfer = async {
                    if let Ok(Some((socket, server))) = timeout(DEADLINE, connect).await {
                        bridge(socket, server, state.read_only(), DEADLINE).await;
                    }
                };
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => {}
                    _ = expiry.cancelled() => {}
                    _ = transfer => {}
                }
                drop(permit);
            });
            reply
        }
        (&Method::GET, _) => match super::asset(path) {
            Some((mime, bytes)) => {
                let mut reply = Response::new(Full::new(Bytes::from_static(bytes)));
                reply.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
                reply
            }
            None => empty(StatusCode::NOT_FOUND),
        },
        _ => empty(StatusCode::NOT_FOUND),
    }
}

fn frame(s: &str, first: bool, read_only: bool) -> Option<String> {
    if s.len() > MAX_TEXT || s.contains(['\r', '\n']) {
        return None;
    }
    let mut req: Value = serde_json::from_str(s).ok()?;
    if (req["method"].as_str()? == "hello") != first {
        return None;
    }
    let mut line = if first {
        let p = req.get_mut("params")?.as_object_mut()?;
        if read_only {
            p.insert("role".into(), json!("observer"));
        }
        // An absent ID asks the owning server to issue a fresh one.
        p.insert("client".into(), json!({"name":"web"}));
        req.to_string()
    } else {
        s.to_owned()
    };
    line.push('\n');
    (line.len() <= proto::MAX_FRAME).then_some(line)
}

// One message in flight in either direction. Never cancel read_frame to
// service a browser write: it could have consumed only part of a line.
async fn bridge(socket: impl AsyncRead + AsyncWrite + Unpin, server: Stream, read_only: bool, limit: Duration) {
    let config = WebSocketConfig::default()
        .read_buffer_size(8192)
        .max_message_size(Some(MAX_TEXT))
        .max_frame_size(Some(MAX_TEXT))
        .write_buffer_size(0)
        .max_write_buffer_size(proto::MAX_FRAME + 256);
    let ws = WebSocketStream::from_raw_socket(socket, Role::Server, Some(config)).await;
    let (mut sink, mut source) = ws.split();
    let (reader, mut writer) = tokio::io::split(server);
    let mut reader = BufReader::new(reader);
    let from_browser = async {
        let mut first = true;
        loop {
            let next = if first {
                let Ok(next) = timeout(limit, source.next()).await else { break };
                next
            } else {
                source.next().await
            };
            match next {
                Some(Ok(Message::Text(s))) => {
                    let Some(line) = frame(&s, first, read_only) else { break };
                    if !matches!(timeout(limit, writer.write_all(line.as_bytes())).await, Ok(Ok(()))) {
                        break;
                    }
                    first = false;
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) if !first => {}
                _ => break,
            }
        }
    };
    let to_browser = async {
        while let Ok(Some(mut s)) = proto::read_frame(&mut reader).await {
            s.pop();
            if !matches!(timeout(limit, sink.send(Message::text(s))).await, Ok(Ok(()))) {
                break;
            }
        }
    };
    tokio::select! { _ = from_browser => {}, _ = to_browser => {} }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_and_the_target_must_agree() {
        let ip = IpAddr::from([127, 0, 0, 1]);
        let local = "127.0.0.1:7888";
        let hosts = ["work.example".to_owned()];
        let mut h = HeaderMap::new();
        h.insert("host", local.parse().unwrap());
        assert_eq!(check(&h, local, &hosts, false, ip, &[], false), Some(false));
        assert_eq!(check(&h, local, &hosts, false, ip, &[], true), None);
        h.insert("origin", "http://127.0.0.1:7888".parse().unwrap());
        assert_eq!(check(&h, local, &hosts, false, ip, &[], true), Some(false));
        assert_eq!(check(&h, local, &hosts, true, ip, &[], true), None);
        h.append("origin", "http://other.example".parse().unwrap());
        assert_eq!(check(&h, local, &hosts, false, ip, &[], true), None);
        h.insert("host", "other.example".parse().unwrap());
        h.insert("origin", "https://other.example".parse().unwrap());
        assert_eq!(check(&h, local, &hosts, true, ip, &[], true), None);
        h.insert("host", "work.example".parse().unwrap());
        h.insert("origin", "https://work.example".parse().unwrap());
        assert_eq!(check(&h, local, &hosts, true, ip, &[], true), Some(true));
        h.append("host", local.parse().unwrap());
        assert_eq!(check(&h, local, &hosts, true, ip, &[], true), None);
    }

    #[test]
    fn only_the_named_proxy_can_report_a_secure_external_origin() {
        let ip = IpAddr::from([127, 0, 0, 1]);
        let local = "127.0.0.1:7888";
        let hosts = ["work.example".to_owned()];
        let mut h = HeaderMap::new();
        h.insert("host", local.parse().unwrap());
        h.insert("origin", "http://127.0.0.1:7888".parse().unwrap());
        assert_eq!(check(&h, local, &hosts, false, ip, &[ip], true), None);
        h.insert("origin", "https://work.example".parse().unwrap());
        h.insert("x-forwarded-host", "work.example".parse().unwrap());
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        assert_eq!(check(&h, local, &hosts, false, ip, &[], true), None);
        assert_eq!(check(&h, local, &hosts, false, ip, &[ip], true), Some(true));
        h.insert("host", "other.example".parse().unwrap());
        assert_eq!(check(&h, local, &hosts, false, ip, &[ip], true), None);
        h.insert("host", local.parse().unwrap());
        h.append("x-forwarded-host", "other.example".parse().unwrap());
        assert_eq!(check(&h, local, &hosts, false, ip, &[ip], true), None);
    }

    #[test]
    fn browser_cannot_choose_another_clients_identity_or_raise_its_role() {
        let hello = json!({"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":1,
            "role":"operator","client":{"id":"claimed","name":"terminal"}}})
        .to_string();
        let line = frame(&hello, true, true).unwrap();
        let req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(req["params"]["role"], "observer");
        assert_eq!(req["params"]["client"]["id"], Value::Null);
        assert_eq!(req["params"]["protocol"], 1);
        assert!(frame(&hello, false, false).is_none());
        assert!(frame(&format!("{hello}\n{hello}"), true, false).is_none());
        let call = json!({"method":"session.list","id":2}).to_string();
        assert!(frame(&call, true, false).is_none());
        assert!(frame(&call, false, true).is_some());
        assert!(frame(&format!("{call}\r{hello}"), false, true).is_none());
        assert!(frame(&" ".repeat(16 << 20), false, false).is_none());
    }

    #[tokio::test]
    async fn strangers_are_bounded_and_the_oldest_makes_room() {
        let all = Arc::new(Strangers::default());
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        let mut other = VecDeque::from([all.admit(ip(1), PER_PEER).await]);
        let mut own = VecDeque::new();
        for _ in 0..PER_PEER {
            own.push_back(all.admit(ip(2), PER_PEER).await);
        }
        assert!(own.iter().chain(&other).all(|p| !p.gone.is_cancelled()));
        // One address reached its limit. That costs only itself.
        own.push_back(all.admit(ip(2), PER_PEER).await);
        assert!(own[0].gone.is_cancelled() && !own[1].gone.is_cancelled() && !other[0].gone.is_cancelled());
        own.pop_front();
        // Behind a proxy one address may have them all.
        let proxied = STRANGERS - PER_PEER - 1;
        for _ in 0..proxied {
            other.push_back(all.admit(ip(3), STRANGERS).await);
        }
        assert!(own.iter().chain(&other).all(|p| !p.gone.is_cancelled()));
        assert_eq!(all.waiting.lock().unwrap().len(), STRANGERS);
        // None is left, so the oldest of all is told to go. The new one waits
        // until it has, and there are never more sockets than places.
        let next = tokio::spawn({
            let all = all.clone();
            async move { all.admit(ip(4), PER_PEER).await }
        });
        other[0].gone.cancelled().await;
        tokio::task::yield_now().await;
        assert!(!next.is_finished());
        other.pop_front();
        let next = timeout(Duration::from_secs(5), next).await.unwrap().unwrap();
        assert!(!next.gone.is_cancelled());
        drop((own, other, next));
        assert_eq!(all.waiting.lock().unwrap().len(), 0);
        assert_eq!(all.places.available_permits(), STRANGERS);
    }

    #[test]
    fn a_browser_offers_the_name_and_one_key() {
        let of = |all: &[&str]| {
            let mut h = HeaderMap::new();
            for v in all {
                h.append("sec-websocket-protocol", v.parse().unwrap());
            }
            offered(&h).map(str::to_owned)
        };
        assert_eq!(of(&["healix, healix.key.a"]).as_deref(), Some("a"));
        assert_eq!(of(&["healix,healix.key.a"]).as_deref(), Some("a"));
        for bad in [
            &[][..],
            &["healix"],
            &["healix.key.a"],
            &["healix.key.a, healix"],
            &["healix, a"],
            &["healix, healix.key.a, healix.key.a"],
            &["healix, healix.key.a, chat"],
            &["healix, healix.key.a", "healix, healix.key.a"],
            &["healix", "healix.key.a"],
        ] {
            assert_eq!(of(bad), None, "{bad:?}");
        }
    }

    #[tokio::test]
    async fn the_browser_cannot_reserve_an_oversized_frame() {
        let (mut attacker, socket) = tokio::io::duplex(64);
        let (server, _peer) = tokio::io::duplex(64);
        // A masked text frame announcing MAX_FRAME bytes. Do not send the body.
        let mut header = vec![0x81, 0xff];
        header.extend_from_slice(&(16_u64 << 20).to_be_bytes());
        header.extend_from_slice(&[1, 2, 3, 4]);
        attacker.write_all(&header).await.unwrap();
        let run = bridge(socket, Box::new(server), true, Duration::from_secs(30));
        assert!(timeout(Duration::from_secs(2), run).await.is_ok());
    }

    #[tokio::test]
    async fn a_browser_that_stops_reading_releases_its_connection() {
        let (browser, socket) = tokio::io::duplex(128);
        let (server, mut peer) = tokio::io::duplex(4096);
        let mut client = WebSocketStream::from_raw_socket(browser, Role::Client, None).await;
        let hello = json!({"method":"hello","params":{"protocol":1,"role":"operator"}});
        client.send(Message::text(hello.to_string())).await.unwrap();
        let task = tokio::spawn(bridge(socket, Box::new(server), true, Duration::from_millis(100)));
        let mut reader = BufReader::new(&mut peer);
        let greeting = proto::read_frame(&mut reader).await.unwrap().unwrap();
        let req: Value = serde_json::from_str(&greeting).unwrap();
        assert_eq!(req["params"]["role"], "observer");
        peer.write_all(format!("{}\n", "x".repeat(2048)).as_bytes()).await.unwrap();
        assert!(timeout(Duration::from_secs(2), task).await.unwrap().is_ok());
        assert!(peer.write_all(b"next\n").await.is_err());
    }
}
