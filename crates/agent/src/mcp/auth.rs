//! OAuth state lives only in the local daemon. Never serialize this state or
//! send credentials through the RPC connection, even to the login client.
use super::{Mcp, Slot, takes_login};
use crate::Runtime;
use crate::tools::{Near, near};
use anyhow::{Context, Result, ensure};
use healix_core::{Config, i18n::Said, redact::register};
use reqwest::Url;
use rmcp::transport::auth::{
    AuthorizationManager, AuthorizationMetadataSource, AuthorizationRequest, AuthorizationSession, OAuthHttpClient,
    OAuthHttpClientFuture, OAuthHttpRequest,
};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::instrument::WithSubscriber;

const REDIRECT: &str = "http://127.0.0.1:8493/callback";
const MAX: usize = 1024 * 1024;
/// How long a person has to log in.
const LOGIN: Duration = Duration::from_secs(300);

pub(super) struct Pending {
    session: String,
    started: Instant,
    state: AuthorizationSession,
    issuer: String,
    require_issuer: bool,
    csrf: String,
}

pub(super) struct Grant {
    pub session: String,
    manager: AuthorizationManager,
    digest: String,
    /// When it ends, if nothing can renew it.
    until: Option<Instant>,
}

impl Grant {
    pub fn over(&self) -> bool {
        self.until.is_some_and(|t| t <= Instant::now())
    }

    async fn note_end(&mut self) {
        let held = self.manager.get_credentials().await.ok().and_then(|c| c.1);
        let held = held.and_then(|t| serde_json::to_value(t).ok()).unwrap_or_default();
        let secs = held["expires_in"].as_u64().filter(|_| !held["refresh_token"].is_string());
        self.until = secs.and_then(|s| Instant::now().checked_add(Duration::from_secs(s)));
    }

    /// Reopen the transport before its next call if a refresh rotated
    /// credentials. A failed refresh must not send an anonymous request.
    pub async fn token(&mut self) -> Result<(String, bool)> {
        let value = quiet(self.manager.get_access_token()).await?;
        let digest = healix_core::sha256_hex(value.as_bytes());
        let changed = self.digest != digest;
        self.digest = digest;
        if changed {
            self.note_end().await;
        }
        Ok((value, changed))
    }
}

fn failed() -> Said {
    Said::new("e.mcp_auth_failed")
}

/// The SDK's debug traces can contain the authorization code. Do not log
/// provider errors either, as they may echo any part of the request.
async fn quiet<T, E>(work: impl Future<Output = Result<T, E>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(30), work.with_subscriber(tracing::subscriber::NoSubscriber::default()))
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed().into())
}

/// A client that reaches only this address, if the policy allows it.
pub(super) async fn checked(cfg: &Config, url: &Url) -> Result<reqwest::Client> {
    Ok(place(cfg, url).await?.0)
}

/// The same, and where the address leads: the farthest and the nearest.
async fn place(cfg: &Config, url: &Url) -> Result<(reqwest::Client, Near, Near)> {
    let host = url.host_str().context("host")?.trim_matches(['[', ']']);
    let loopback = host.parse::<std::net::IpAddr>().is_ok_and(|p| p.is_loopback()) || host == "localhost";
    ensure!(url.scheme() == "https" || (url.scheme() == "http" && loopback), failed());
    ensure!(url.username().is_empty() && url.password().is_none() && url.fragment().is_none(), failed());
    let addrs =
        crate::tools::checked_addrs(cfg, host, url.port_or_known_default().context("port")?).await?.context("dns")?;
    ensure!(!addrs.is_empty() && (!loopback || addrs.iter().all(|a| a.ip().is_loopback())), failed());
    let all = || addrs.iter().map(|a| near(a.ip()));
    let (far, close) = (all().min().context("dns")?, all().max().context("dns")?);
    let client = healix_providers::http_client()
        .no_proxy()
        .resolve_to_addrs(host, &addrs)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok((client, far, close))
}

struct Checked {
    config: Config,
    resource: Url,
    /// Where the server is. What it names may not be nearer to this machine,
    /// or a server elsewhere could send the daemon to services here.
    reach: Mutex<Near>,
}

impl Checked {
    async fn new(config: Config, resource: Url) -> Result<Self> {
        let far = place(&config, &resource).await?.1;
        Ok(Self { config, resource, reach: Mutex::new(far) })
    }

    async fn client(&self, url: &Url) -> Result<reqwest::Client> {
        let (client, far, close) = place(&self.config, url).await?;
        let mut reach = self.reach.lock().unwrap_or_else(|e| e.into_inner());
        if url.host() == self.resource.host() {
            // Its name may lead somewhere else than before.
            *reach = far.min(*reach);
        }
        ensure!(close <= *reach, failed());
        Ok(client)
    }
}

type Sent = std::result::Result<http::Response<Vec<u8>>, Box<dyn std::error::Error + Send + Sync>>;

impl OAuthHttpClient for Checked {
    fn execute(&self, op: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(self.send(op.request))
    }
}

impl Checked {
    async fn send(&self, request: http::Request<Vec<u8>>) -> Sent {
        let (parts, body) = request.into_parts();
        let url = Url::parse(&parts.uri.to_string())?;
        let client = self.client(&url).await?;
        let post = parts.method == http::Method::POST;
        let mut response = client
            .request(parts.method, url)
            .headers(parts.headers)
            .body(body)
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        let status = response.status();
        if status.is_redirection() {
            return Err("redirect".into());
        }
        let mut reply = http::Response::builder().status(status);
        *reply.headers_mut().ok_or("headers")? = response.headers().clone();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > MAX {
                return Err("size".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        if status.is_success() && !bytes.is_empty() {
            let value: Value = serde_json::from_slice(&bytes)?;
            if value.get("authorization_servers").is_some() && value["resource"] != self.resource.as_str() {
                return Err("resource".into());
            }
            if post {
                for field in ["access_token", "refresh_token", "client_secret", "id_token", "registration_access_token"]
                {
                    if let Some(secret) = value[field].as_str() {
                        if secret.len() < 6 {
                            return Err("short credential".into());
                        }
                        register(secret);
                    }
                }
            }
        }
        Ok(reply.body(bytes)?)
    }
}

fn single(url: &Url, key: &str) -> Result<Option<String>> {
    let mut values = url.query_pairs().filter(|(k, _)| k == key);
    let first = values.next().map(|(_, v)| v.into_owned());
    ensure!(values.next().is_none(), failed());
    Ok(first)
}

impl Pending {
    async fn begin(cfg: &Config, resource: Url, session: String, client: Option<&str>) -> Result<(String, Self)> {
        ensure!(resource.query().is_none(), failed());
        let network = Arc::new(Checked::new(cfg.clone(), resource.clone()).await?);
        let mut manager = AuthorizationManager::new_with_oauth_http_client(resource.clone(), network.clone()).await?;
        let resolved = manager.resolve_metadata_from_challenge(None).await?;
        ensure!(matches!(resolved.source, AuthorizationMetadataSource::ProtectedResourceMetadata), failed());
        let meta = resolved.metadata;
        let issuer = meta.issuer.clone().context("issuer")?;
        network.client(&Url::parse(&issuer)?).await?;
        let require_issuer =
            meta.additional_fields.get("authorization_response_iss_parameter_supported") == Some(&Value::Bool(true));
        ensure!(
            meta.code_challenge_methods_supported.as_ref().is_some_and(|v| v.iter().any(|m| m == "S256")),
            failed()
        );
        manager.set_expected_issuer(issuer.clone())?;
        network.client(&Url::parse(&meta.token_endpoint)?).await?;
        network.client(&Url::parse(&meta.authorization_endpoint)?).await?;
        if let Some(e) = &meta.registration_endpoint {
            network.client(&Url::parse(e)?).await?;
        }
        let mut request =
            AuthorizationRequest::new(REDIRECT).with_client_name("HEALIX").with_application_type("native");
        if let Some(id) = client {
            request = request.with_preregistered_client(id);
        } else {
            ensure!(meta.registration_endpoint.is_some(), failed());
        }
        manager.set_metadata(meta);
        let state =
            AuthorizationSession::new(manager, request.with_initial_scope_selection()).await.map_err(|(_, e)| e)?;
        let address = state.get_authorization_url().to_owned();
        let u = Url::parse(&address)?;
        network.client(&u).await?;
        ensure!(
            single(&u, "resource")?.as_deref() == Some(resource.as_str())
                && single(&u, "code_challenge_method")?.as_deref() == Some("S256")
                && single(&u, "redirect_uri")?.as_deref() == Some(REDIRECT),
            failed()
        );
        let csrf = single(&u, "state")?.filter(|v| !v.is_empty()).context("state")?;
        Ok((address, Self { session, started: Instant::now(), state, issuer, require_issuer, csrf }))
    }

    async fn finish(self, session: &str, callback: &str) -> Result<Grant> {
        ensure!(session == self.session && self.started.elapsed() < LOGIN, failed());
        let u = Url::parse(callback)?;
        ensure!(
            u.fragment().is_none() && u.as_str().split_once('?').is_some_and(|(base, _)| base == REDIRECT),
            failed()
        );
        ensure!(single(&u, "state")?.as_deref() == Some(&self.csrf), failed());
        let issuer = single(&u, "iss")?;
        ensure!(issuer.as_ref().map_or(!self.require_issuer, |i| i == &self.issuer), failed());
        ensure!(single(&u, "error")?.is_none(), failed());
        let code = single(&u, "code")?.filter(|s| !s.is_empty()).context("code")?;
        self.state.handle_callback_with_issuer(&code, &self.csrf, issuer.as_deref()).await?;
        let manager = self.state.auth_manager;
        let mut grant = Grant { session: self.session, manager, digest: String::new(), until: None };
        grant.note_end().await;
        Ok(grant)
    }
}

impl Mcp {
    /// Whether somebody is logged in to a server, or about to be. This is
    /// lost with the process. Unknown counts as yes.
    pub fn logged_in(&self) -> bool {
        self.slots().values().any(|slot| {
            let (Ok(pending), Ok(server)) = (slot.pending.try_lock(), slot.server.try_lock()) else { return true };
            pending.as_ref().is_some_and(|(_, p)| p.started.elapsed() < LOGIN)
                || server.grant.as_ref().is_some_and(|g| !g.over())
        })
    }

    fn own(&self, rt: &Runtime, name: &str, session: &str) -> Result<Arc<Slot>> {
        let info = rt.sessions.get(session)?;
        ensure!(info.parent_id.is_none(), failed());
        self.sync(rt, info.workspace.as_ref());
        let slot = self.slots().remove(&(None, name.into())).context(failed())?;
        ensure!(takes_login(None, &slot.cfg), failed());
        Ok(slot)
    }

    pub async fn login(
        &self,
        rt: &Runtime,
        connection: u64,
        name: &str,
        session: &str,
        client: Option<&str>,
    ) -> Result<String> {
        let session = rt.sessions.get(session)?.id;
        let slot = self.own(rt, name, &session)?;
        let resource = Url::parse(&slot.cfg.url).map_err(|_| failed())?;
        let (address, pending) = quiet(Pending::begin(&rt.config, resource, session, client)).await?;
        *slot.pending.lock().await = Some((connection, pending));
        Ok(address)
    }

    pub async fn complete(
        &self,
        rt: &Runtime,
        connection: u64,
        name: &str,
        session: &str,
        callback: &str,
    ) -> Result<()> {
        let session = rt.sessions.get(session)?.id;
        let slot = self.own(rt, name, &session)?;
        let mut pending = slot.pending.lock().await;
        ensure!(pending.as_ref().is_some_and(|(owner, _)| *owner == connection), failed());
        let grant = quiet(pending.take().context(failed())?.1.finish(&session, callback)).await?;
        ensure!(!slot.stop.is_cancelled() && rt.external.current().mcp.get(name) == Some(&slot.cfg), failed());
        let mut server = slot.server.lock().await;
        // Also the tools that an earlier login showed.
        server.log_out(rt, name);
        *server = super::Server { grant: Some(grant), ..Default::default() };
        Ok(())
    }

    /// End the logins of a session that has ended. One that is busy is not
    /// waited for.
    pub async fn leave(&self, rt: &Arc<Runtime>, session: &str) {
        for ((scope, name), slot) in self.slots() {
            if scope.is_some() {
                continue;
            }
            let busy = slot.pending.try_lock().is_err() || slot.server.try_lock().is_err();
            let (rt, session) = (rt.clone(), session.to_string());
            let end = async move {
                let mut pending = slot.pending.lock().await;
                pending.take_if(|(_, p)| p.session == session);
                let mut server = slot.server.lock().await;
                if server.grant.as_ref().is_some_and(|g| g.session == session) {
                    server.log_out(&rt, &name);
                }
            };
            if busy {
                tokio::spawn(end);
            } else {
                end.await;
            }
        }
    }

    /// Returns the session that was logged in.
    pub async fn logout(&self, rt: &Runtime, name: &str) -> Result<Option<String>> {
        let slot = self.slots().remove(&(None, name.into())).context(failed())?;
        let mut pending = slot.pending.lock().await;
        pending.take();
        let mut server = slot.server.lock().await;
        let session = server.grant.as_ref().map(|g| g.session.clone());
        server.log_out(rt, name);
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(reach: Near) -> Checked {
        let resource = Url::parse("https://mcp.example/mcp").unwrap();
        Checked { config: Config::default(), resource, reach: Mutex::new(reach) }
    }

    /// Only the check of an address: nothing is contacted.
    #[tokio::test]
    async fn a_server_names_no_endpoint_nearer_than_itself() {
        let goes = async |c: &Checked, u: &str| c.client(&Url::parse(u).unwrap()).await.is_ok();
        let (public, private, here) = (at(Near::Public), at(Near::Private), at(Near::Loopback));
        assert!(public.config.policy.allow_private_hosts, "that alone does not open them");
        for u in ["http://127.0.0.1:9/token", "http://localhost:9/token", "https://127.0.0.1/t", "https://[::1]/t"] {
            assert!(!goes(&public, u).await && !goes(&private, u).await && goes(&here, u).await, "{u}");
        }
        assert!(!goes(&private, "https://[::ffff:127.0.0.1]/t").await, "the same in another address");
        for u in ["https://10.0.0.1/t", "https://192.168.1.1/t", "https://100.64.0.1/t", "https://[fd00::1]/t"] {
            assert!(!goes(&public, u).await && goes(&private, u).await && goes(&here, u).await, "{u}");
        }
        for c in [&public, &private, &here] {
            assert!(goes(c, "https://1.1.1.1/t").await);
            for u in ["http://1.1.1.1/t", "http://10.0.0.1/t", "https://169.254.169.254/t", "https://[fe80::1]/t"] {
                assert!(!goes(c, u).await, "{u}");
            }
        }
        let mut closed = at(Near::Private);
        closed.config.policy.allow_private_hosts = false;
        assert!(!goes(&closed, "https://10.0.0.1/t").await);
    }

    #[tokio::test]
    async fn a_server_whose_name_leads_elsewhere_later_loses_what_was_near() {
        let mut c = at(Near::Private);
        // Stands for a name that was a private address before.
        c.resource = Url::parse("https://1.1.1.1/mcp").unwrap();
        let near = Url::parse("https://10.0.0.1/token").unwrap();
        assert!(c.client(&near).await.is_ok());
        assert!(c.client(&c.resource.clone()).await.is_ok());
        assert!(c.client(&near).await.is_err());
    }

    #[tokio::test]
    async fn a_request_to_an_endpoint_that_is_too_near_is_not_sent() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/register", l.local_addr().unwrap());
        let request = http::Request::post(url).body(vec![]).unwrap();
        assert!(at(Near::Public).send(request).await.is_err());
        assert!(tokio::time::timeout(Duration::from_millis(200), l.accept()).await.is_err(), "nobody came");
    }
}
