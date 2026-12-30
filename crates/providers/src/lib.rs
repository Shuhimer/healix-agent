//! Provider-independent language model interface.
mod anthropic;
mod billed;
mod effort;
mod gate;
mod mock;
mod openai;
mod reason;
mod replay;
mod responses;
mod router;
mod sse;
pub mod types;

pub use gate::Gate;
pub use router::{ModelRef, ModelRouter, ModelStats, ProviderStats};
pub use types::*;

use healix_core::config::{ProviderConfig, ProviderKind};
use std::sync::Arc;

/// HTTP client used across the application, with a single TLS backend.
pub fn http_client() -> reqwest::ClientBuilder {
    ensure_tls();
    reqwest::Client::builder()
        .user_agent(concat!("healix/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(15))
}

/// For requests with headers that may hold credentials: they never go to
/// another host.
pub fn stay_on_host() -> reqwest::redirect::Policy {
    let origin = |u: &reqwest::Url| (u.scheme().to_string(), u.host_str().map(String::from), u.port_or_known_default());
    reqwest::redirect::Policy::custom(move |a| {
        let same = a.previous().first().map(origin) == Some(origin(a.url()));
        if a.previous().len() < 5 && same { a.follow() } else { a.stop() }
    })
}

/// Choose the TLS backend for everything that uses rustls.
pub fn ensure_tls() {
    // Fails only if a provider is already installed, which is what we want.
    // Deprecated upstream in favour of aws-lc-rs, which needs a C toolchain,
    // CMake and NASM on Windows. See docs/adr/0004-tls-backend.md.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Create the adapter for one configured provider.
pub fn create(name: &str, cfg: &ProviderConfig) -> Result<Arc<dyn Provider>, ProviderError> {
    let key = match &cfg.api_key {
        Some(r) => Some(healix_core::secret::resolve_key(r).map_err(|e| ProviderError::Auth(e.to_string()))?),
        None => None,
    };
    Ok(match cfg.kind {
        ProviderKind::OpenaiCompatible => Arc::new(openai::OpenAi::new(name, cfg, key)?),
        ProviderKind::Openai => Arc::new(responses::Responses(openai::OpenAi::new(name, cfg, key)?)),
        ProviderKind::Anthropic => Arc::new(anthropic::Anthropic::new(name, cfg, key)?),
        ProviderKind::Mock => Arc::new(mock::Mock::new(cfg)?),
    })
}
