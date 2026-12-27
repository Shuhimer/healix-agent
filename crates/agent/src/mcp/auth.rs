//! OAuth state lives only in the local daemon. Never serialize this state or
//! send credentials through the RPC connection, even to the login client.
use super::{Mcp, Slot};
use crate::Runtime;
use anyhow::{Context, Result, ensure};
use healix_core::{Config, i18n::Said, redact::register};
use reqwest::Url;
use rmcp::transport::auth::{
    AuthorizationManager, AuthorizationMetadataSource, AuthorizationRequest, AuthorizationSession, OAuthHttpClient,
    OAuthHttpClientFuture, OAuthHttpRequest,
};
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::instrument::WithSubscriber;

const REDIRECT: &str = "http://127.0.0.1:8493/callback";
const MAX: usize = 1024 * 1024;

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
}

impl Grant {
    /// Reopen the transport before its next call if a refresh rotated
    /// credentials. A failed refresh must not send an anonymous request.
    pub async fn token(&mut self) -> Result<(String, bool)> {
        let value = quiet(self.manager.get_access_token()).await?;
        let digest = healix_core::sha256_hex(value.as_bytes());
        let changed = self.digest != digest;
        self.digest = digest;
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

pub(super) async fn checked(cfg: &Config, url: &Url) -> Result<reqwest::Client> {
    let host = url.host_str().context("host")?.trim_matches(['[', ']']);
    let loopback = host.parse::<std::net::IpAddr>().is_ok_and(|p| p.is_loopback()) || host == "localhost";
    ensure!(url.scheme() == "https" || (url.scheme() == "http" && loopback), failed());
    ensure!(url.username().is_empty() && url.password().is_none() && url.fragment().is_none(), failed());
    let addrs =
        crate::tools::checked_addrs(cfg, host, url.port_or_known_default().context("port")?).await?.context("dns")?;
    ensure!(!addrs.is_empty() && (!loopback || addrs.iter().all(|a| a.ip().is_loopback())), failed());
    Ok(healix_providers::http_client()
        .no_proxy()
        .resolve_to_addrs(host, &addrs)
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

struct Checked {
    config: Config,
    resource: Url,
}

impl OAuthHttpClient for Checked {
    fn execute(&self, op: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(async move {
            let (parts, body) = op.request.into_parts();
            let url = Url::parse(&parts.uri.to_string())?;
            let client = checked(&self.config, &url).await?;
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
                    for field in
                        ["access_token", "refresh_token", "client_secret", "id_token", "registration_access_token"]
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
        })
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
        checked(cfg, &resource).await?;
        ensure!(resource.query().is_none(), failed());
        let network = Arc::new(Checked { config: cfg.clone(), resource: resource.clone() });
        let mut manager = AuthorizationManager::new_with_oauth_http_client(resource.clone(), network).await?;
        let resolved = manager.resolve_metadata_from_challenge(None).await?;
        ensure!(matches!(resolved.source, AuthorizationMetadataSource::ProtectedResourceMetadata), failed());
        let meta = resolved.metadata;
        let issuer = meta.issuer.clone().context("issuer")?;
        checked(cfg, &Url::parse(&issuer)?).await?;
        let require_issuer =
            meta.additional_fields.get("authorization_response_iss_parameter_supported") == Some(&Value::Bool(true));
        ensure!(
            meta.code_challenge_methods_supported.as_ref().is_some_and(|v| v.iter().any(|m| m == "S256")),
            failed()
        );
        manager.set_expected_issuer(issuer.clone())?;
        checked(cfg, &Url::parse(&meta.token_endpoint)?).await?;
        checked(cfg, &Url::parse(&meta.authorization_endpoint)?).await?;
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
        checked(cfg, &u).await?;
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
        ensure!(session == self.session && self.started.elapsed() < Duration::from_secs(300), failed());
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
        Ok(Grant { session: self.session, manager: self.state.auth_manager, digest: String::new() })
    }
}

impl Mcp {
    fn own(&self, rt: &Runtime, name: &str, session: &str) -> Result<Arc<Slot>> {
        let info = rt.sessions.get(session)?;
        ensure!(info.parent_id.is_none(), failed());
        self.sync(rt, info.workspace.as_ref());
        let slot = self.slots().remove(&(None, name.into())).context(failed())?;
        ensure!(!slot.cfg.url.is_empty() && slot.cfg.auth_token.is_none() && slot.cfg.headers.is_empty(), failed());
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
        if let Some(c) = server.client.take() {
            c.cancellation_token().cancel();
        }
        *server = super::Server { grant: Some(grant), ..Default::default() };
        Ok(())
    }

    pub async fn logout(&self, rt: &Runtime, name: &str) -> Result<()> {
        let slot = self.slots().remove(&(None, name.into())).context(failed())?;
        let mut pending = slot.pending.lock().await;
        pending.take();
        let mut server = slot.server.lock().await;
        if let Some(c) = server.client.take() {
            c.cancellation_token().cancel();
        }
        *server = super::Server { login_required: true, ..Default::default() };
        rt.registry.remove_prefix(&format!("mcp__{name}__"), None);
        Ok(())
    }
}
