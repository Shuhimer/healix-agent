//! Model selection, bounded retries, circuit breaking and fallback.
use crate::gate::Gate;
use crate::types::*;
use healix_core::config::{Config, ModelConfig, ProviderConfig};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Consecutive failed requests that open a provider's circuit.
const BREAKER_FAILURES: u32 = 3;
const BREAKER_OPEN: Duration = Duration::from_secs(60);
/// How often a request is repeated if another model can answer instead, and
/// the longest pause before that.
const FOLLOWED_RETRIES: u32 = 2;
const FOLLOWED_DELAY: Duration = Duration::from_secs(5);
const MAX_DELAY: Duration = Duration::from_secs(60);
/// Less writing than this does not tell how fast a model is.
const SHORTEST: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelRef {
    pub provider: String,
    pub model: String,
}

impl std::fmt::Display for ModelRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

/// What this process measured about one model.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ModelStats {
    pub model: String,
    pub requests: u64,
    pub failures: u64,
    pub rate_limited: u64,
    /// Averages over successful requests, weighted towards recent ones.
    pub latency_ms: Option<f64>,
    pub first_token_ms: Option<f64>,
    /// Over the time in which the model wrote, thinking and calls included.
    pub tokens_per_sec: Option<f64>,
    /// Tokens and seconds behind it, recent ones counting more.
    #[serde(skip)]
    written: (f64, f64),
    pub last_error: Option<String>,
    pub last_used: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ProviderStats {
    pub provider: String,
    pub active: usize,
    pub queued: usize,
    pub limit: usize,
    /// `ok`, `paused` after repeated failures, or `unused`.
    pub state: String,
    pub models: Vec<ModelStats>,
}

/// When the parts of one answer began.
#[derive(Default)]
struct Clock {
    /// Anything that counts as output.
    output: OnceLock<Duration>,
    text: OnceLock<Duration>,
    /// It thought at a time that nobody knows.
    unknown: OnceLock<()>,
}

impl Clock {
    fn saw(&self, e: &StreamEvent, at: Duration) {
        match e {
            StreamEvent::Text(_) => {
                self.text.get_or_init(|| at);
            }
            StreamEvent::ToolCall(_) | StreamEvent::Thinking { seen: true } => {}
            StreamEvent::Thinking { seen: false } => {
                self.unknown.get_or_init(|| ());
                return;
            }
            StreamEvent::PublicSummary(_)
            | StreamEvent::EffortLowered { .. }
            | StreamEvent::Retry { .. }
            | StreamEvent::Fallback { .. }
            | StreamEvent::Billed { .. } => return,
        }
        self.output.get_or_init(|| at);
    }

    /// How long the model wrote, if that can be told. What a service holds back
    /// and sends at once says nothing about it.
    fn writing(&self, took: Duration) -> Option<Duration> {
        let writing = took.saturating_sub(*self.output.get()?);
        (self.unknown.get().is_none() && writing >= SHORTEST).then_some(writing)
    }
}

#[derive(Default)]
struct Breaker {
    failures: u32,
    open_until: Option<Instant>,
}

/// The part of the settings that can change while the process runs.
struct Setup {
    providers: BTreeMap<String, ProviderConfig>,
    model: ModelConfig,
}

pub struct ModelRouter {
    setup: Mutex<Arc<Setup>>,
    clients: Mutex<HashMap<String, Arc<dyn Provider>>>,
    breakers: Mutex<HashMap<String, Breaker>>,
    /// Replaces the configured default for this process.
    selected: Mutex<Option<ModelRef>>,
    total: Gate,
    gates: Mutex<HashMap<String, Gate>>,
    stats: Mutex<BTreeMap<(String, String), ModelStats>>,
}

impl ModelRouter {
    pub fn new(config: Config) -> Self {
        Self {
            total: Gate::new(config.limits.max_llm_requests),
            gates: Mutex::new(
                config.providers.iter().map(|(k, p)| (k.clone(), Gate::new(p.max_concurrency))).collect(),
            ),
            setup: Mutex::new(Arc::new(Setup { providers: config.providers, model: config.model })),
            clients: Default::default(),
            breakers: Default::default(),
            selected: Default::default(),
            stats: Default::default(),
        }
    }

    fn setup(&self) -> Arc<Setup> {
        self.setup.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Use providers and models of changed settings from the next request on.
    /// Returns what keeps one of the changed providers from being used.
    pub fn reload(&self, new: &Config) -> Vec<String> {
        let old = self.setup();
        let same = |n: &str| {
            let json = |p: Option<&ProviderConfig>| serde_json::to_value(p).ok();
            json(old.providers.get(n)) == json(new.providers.get(n))
                && old.providers.get(n).and_then(|p| p.inherited_effort.as_ref())
                    == new.providers.get(n).and_then(|p| p.inherited_effort.as_ref())
        };
        let changed: Vec<&String> =
            new.providers.keys().chain(old.providers.keys().filter(|k| !new.providers.contains_key(*k))).collect();
        let changed: Vec<&String> = changed.into_iter().filter(|n| !same(n)).collect();
        *self.setup.lock().unwrap_or_else(|e| e.into_inner()) =
            Arc::new(Setup { providers: new.providers.clone(), model: new.model.clone() });
        let mut problems = vec![];
        for n in changed {
            self.clients.lock().unwrap_or_else(|e| e.into_inner()).remove(n);
            self.breakers.lock().unwrap_or_else(|e| e.into_inner()).remove(n);
            let mut gates = self.gates.lock().unwrap_or_else(|e| e.into_inner());
            let Some(p) = new.providers.get(n) else {
                gates.remove(n);
                continue;
            };
            if old.providers.get(n).is_none_or(|o| o.max_concurrency != p.max_concurrency) {
                gates.insert(n.clone(), Gate::new(p.max_concurrency));
            }
            drop(gates);
            if let Err(e) = self.client(n) {
                problems.push(format!("{n}: {}", healix_core::redact::redact(&e.to_string())));
            }
        }
        problems
    }

    /// Check the route without sending a request. A valid fallback can
    /// still serve a resolved model whose primary adapter cannot start.
    pub fn ready_for(&self, model: Option<&str>, task: &str) -> bool {
        let Ok(first) = self.resolve_for(model, task) else { return false };
        let mut ready = self.client(&first.provider).is_ok();
        for fallback in &self.setup().model.fallback {
            let Ok(other) = self.parse(fallback) else { return false };
            ready = ready || self.client(&other.provider).is_ok();
        }
        ready
    }

    pub fn configured(&self) -> bool {
        self.resolve("default").is_ok()
    }

    /// Parse `provider/model`, or a bare model of the default provider.
    pub fn parse(&self, s: &str) -> Result<ModelRef, ProviderError> {
        let setup = self.setup();
        let (provider, model) = match s.split_once('/') {
            // vLLM model names contain slashes; only split on a known provider.
            Some((p, m)) if setup.providers.contains_key(p) => (p, m),
            _ => (setup.model.provider.as_str(), s),
        };
        if !setup.providers.contains_key(provider) || model.is_empty() {
            return Err(ProviderError::NotConfigured(if provider.is_empty() {
                "no model provider is configured".into()
            } else {
                format!("unknown provider or model in {s:?}")
            }));
        }
        Ok(ModelRef { provider: provider.into(), model: model.into() })
    }

    /// A model that the settings name, by `provider/model` or its name alone.
    pub fn known(&self, s: &str) -> Option<ModelRef> {
        let setup = self.setup();
        let m = &setup.model;
        let named = [&m.name].into_iter().chain(&m.fallback).chain(m.tasks.values());
        let mut all: Vec<ModelRef> = named.filter_map(|n| self.parse(n).ok()).collect();
        for (p, c) in &setup.providers {
            all.extend(c.models.iter().map(|m| ModelRef { provider: p.clone(), model: m.clone() }));
        }
        let whole = all.iter().find(|r| r.to_string() == s);
        whole.or_else(|| all.iter().find(|r| r.model == s)).cloned()
    }

    pub fn select(&self, s: &str) -> Result<ModelRef, ProviderError> {
        let m = self.parse(s)?;
        *self.selected.lock().unwrap_or_else(|e| e.into_inner()) = Some(m.clone());
        Ok(m)
    }

    /// The model for a kind of task, or the default model.
    pub fn resolve(&self, task: &str) -> Result<ModelRef, ProviderError> {
        self.resolve_for(None, task)
    }

    /// Like [`resolve`](Self::resolve), with a session's own model first.
    pub fn resolve_for(&self, session_model: Option<&str>, task: &str) -> Result<ModelRef, ProviderError> {
        if let Some(m) = session_model {
            return self.parse(m);
        }
        let setup = self.setup();
        if let Some(m) = setup.model.tasks.get(task) {
            return self.parse(m);
        }
        if let Some(m) = self.selected.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Ok(m);
        }
        self.parse(&setup.model.name)
    }

    /// The preference in the current (possibly reloaded) provider setup.
    pub fn effort_default(&self, model: &ModelRef) -> Option<String> {
        self.setup().providers.get(&model.provider)?.effort(&model.model).map(str::to_owned)
    }

    pub fn client(&self, provider: &str) -> Result<Arc<dyn Provider>, ProviderError> {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = clients.get(provider) {
            return Ok(c.clone());
        }
        let setup = self.setup();
        let cfg = setup
            .providers
            .get(provider)
            .ok_or_else(|| ProviderError::NotConfigured(format!("unknown provider {provider:?}")))?;
        let c = crate::create(provider, cfg)?;
        clients.insert(provider.into(), c.clone());
        Ok(c)
    }

    pub fn capabilities(&self, session_model: Option<&str>, task: &str) -> Result<Capabilities, ProviderError> {
        Ok(self.client(&self.resolve_for(session_model, task)?.provider)?.capabilities())
    }

    /// Send a request for `task`, retrying and falling back as configured.
    pub async fn chat(
        &self,
        task: &str,
        mut req: ChatRequest,
        sink: Sink<'_>,
        cancel: &CancellationToken,
    ) -> Result<ChatResponse, ProviderError> {
        let mut chain = vec![self.resolve_for(req.model_override.as_deref(), task)?];
        for f in &self.setup().model.fallback {
            let m = self.parse(f)?;
            if !chain.contains(&m) {
                chain.push(m);
            }
        }
        let mut last = None;
        // Whether the others can answer at all, which their keys may not allow.
        let mut others = chain.len() == 1;
        let images = std::mem::take(&mut req.images);
        for (i, m) in chain.iter().enumerate() {
            if i > 0 {
                sink(StreamEvent::Fallback { from: chain[i - 1].to_string(), to: m.to_string() });
            }
            req.model = m.model.clone();
            let sees = self.client(&m.provider).is_ok_and(|c| c.capabilities().images);
            req.images = if sees { images.clone() } else { Default::default() };
            // One that is paused itself is no help.
            let followed =
                chain[i + 1..].iter().any(|m| !self.state(&m.provider).0 && self.client(&m.provider).is_ok());
            let mut r = self.attempt(m, &req, followed, sink, cancel).await;
            // What a fallback refuses does not count against the pictures: the
            // first model may accept them. It goes without, this once.
            if i > 0
                && !req.images.is_empty()
                && let Err(e) = &r
                && e.may_be_images()
            {
                sink(StreamEvent::Retry { reason: e.to_string(), delay: Duration::ZERO, attempt: 1, max: 1 });
                req.images = Default::default();
                let bare = self.attempt(m, &req, followed, sink, cancel).await;
                if bare.as_ref().map_or_else(|e| e.try_fallback() || matches!(e, ProviderError::Cancelled), |_| true) {
                    r = bare;
                }
            }
            match r {
                Ok(r) => return Ok(r),
                Err(e) if e.try_fallback() => {
                    others |= i > 0 && e.retryable();
                    if i > 0 && !e.retryable() {
                        tracing::warn!(
                            "the fallback {m} cannot be used: {}",
                            healix_core::redact::redact(&e.to_string())
                        );
                    }
                    // The first says best what is wrong.
                    if i == 0 || e.retryable() {
                        last = Some(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        if !others && last.as_ref().is_some_and(ProviderError::retryable) {
            // It was given up early for nothing, and gets the time that it has
            // without a fallback.
            let m = &chain[0];
            sink(StreamEvent::Fallback { from: chain[chain.len() - 1].to_string(), to: m.to_string() });
            req.model = m.model.clone();
            let sees = self.client(&m.provider).is_ok_and(|c| c.capabilities().images);
            req.images = if sees { images } else { Default::default() };
            return self.attempt(m, &req, false, sink, cancel).await;
        }
        Err(last.unwrap_or(ProviderError::NotConfigured("no model".into())))
    }

    async fn attempt(
        &self,
        m: &ModelRef,
        req: &ChatRequest,
        followed: bool,
        sink: Sink<'_>,
        cancel: &CancellationToken,
    ) -> Result<ChatResponse, ProviderError> {
        let (paused, failed_before) = self.state(&m.provider);
        if paused {
            return Err(ProviderError::Unavailable(format!("{} is paused after repeated failures", m.provider).into()));
        }
        let client = self.client(&m.provider)?;
        let max = self.setup().providers.get(&m.provider).map_or(0, |p| p.max_retries);
        let max = match (followed, failed_before) {
            (false, _) => max,
            (true, false) => max.min(FOLLOWED_RETRIES),
            (true, true) => 0,
        };
        let longest = if followed { FOLLOWED_DELAY } else { MAX_DELAY };
        let mut n = 0;
        loop {
            // The provider's queue first, so that waiting for a busy server
            // does not take a slot from requests to other servers.
            let gate = self.gates.lock().unwrap_or_else(|e| e.into_inner()).get(&m.provider).cloned();
            let own = match gate {
                Some(g) => Some(g.enter(req.priority, &req.owner, cancel).await?),
                None => None,
            };
            let slot = self.total.enter(req.priority, &req.owner, cancel).await?;
            let (start, clock) = (Instant::now(), Clock::default());
            let timed = |e: StreamEvent| {
                clock.saw(&e, start.elapsed());
                sink(e);
            };
            let result = client.chat(req, &timed, cancel).await;
            drop((own, slot));
            self.measure(m, &result, start.elapsed(), &clock);
            let err = match result {
                Ok(r) => {
                    self.breakers.lock().unwrap_or_else(|e| e.into_inner()).remove(&m.provider);
                    return Ok(r);
                }
                Err(e) => e,
            };
            if let Some(d) = err.retry_after().filter(|d| *d > longest) {
                // It says itself when it is back, so this is no failure to count.
                return Err(if d > MAX_DELAY { err.asks_too_long(d) } else { err });
            }
            // What took so long once will do so again.
            let slow = followed && matches!(err, ProviderError::Timeout(_));
            if !err.retryable() || slow || n >= max {
                if err.retryable() {
                    self.record_failure(&m.provider);
                }
                return Err(err);
            }
            let delay = backoff(n, &err);
            sink(StreamEvent::Retry { reason: err.to_string(), delay, attempt: n + 1, max });
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            }
            n += 1;
        }
    }

    fn measure(&self, m: &ModelRef, r: &Result<ChatResponse, ProviderError>, took: Duration, clock: &Clock) {
        if matches!(r, Err(ProviderError::Cancelled)) {
            return;
        }
        let mut all = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        let s = all.entry((m.provider.clone(), m.model.clone())).or_default();
        s.requests += 1;
        s.last_used = Some(healix_core::now());
        let mean = |old: &mut Option<f64>, new: f64| *old = Some(old.map_or(new, |o| o * 0.8 + new * 0.2));
        match r {
            Ok(r) => {
                mean(&mut s.latency_ms, took.as_secs_f64() * 1000.0);
                if let Some(f) = clock.text.get() {
                    mean(&mut s.first_token_ms, f.as_secs_f64() * 1000.0);
                }
                // The sums and not each speed: one short answer that came at once says little.
                if let Some(writing) = clock.writing(took).filter(|_| r.usage.output > 1 && !r.usage.incomplete) {
                    s.written = (s.written.0 * 0.8 + r.usage.output as f64, s.written.1 * 0.8 + writing.as_secs_f64());
                    s.tokens_per_sec = Some(s.written.0 / s.written.1);
                }
            }
            Err(e) => {
                s.failures += 1;
                s.rate_limited += u64::from(matches!(e, ProviderError::RateLimited { .. }));
                s.last_error = Some(healix_core::text::fit(&healix_core::redact::redact(&e.to_string()), 300));
            }
        }
    }

    /// Load and measurements of every configured provider.
    /// Every model that is known by name, and with `online` those that the
    /// services offer. The second part says which of them did not answer.
    pub async fn models(&self, online: bool) -> (Vec<serde_json::Value>, Vec<String>) {
        let default = self.resolve("default").ok().map(|m| m.to_string());
        let setup = self.setup();
        let ask = setup.providers.iter().map(|(name, cfg)| async move {
            let mut names = cfg.models.clone();
            let mut problem = None;
            if online {
                let limit = Duration::from_secs(15);
                let r = match self.client(name) {
                    Ok(c) => tokio::time::timeout(limit, c.models()).await.map_err(|_| "no answer".to_string()),
                    Err(e) => Err(e.to_string()),
                };
                match r {
                    Ok(Ok(all)) => names.extend(all),
                    Ok(Err(e)) => problem = Some(format!("{name}: {}", healix_core::redact::redact(&e.to_string()))),
                    Err(e) => problem = Some(format!("{name}: {e}")),
                }
            }
            (name, cfg.context_window, names, problem)
        });
        let (mut out, mut problems, mut seen) = (vec![], vec![], std::collections::HashSet::new());
        let mut add = |m: String, window: usize| {
            if seen.insert(m.clone()) {
                let is = default.as_ref() == Some(&m);
                out.push(serde_json::json!({"model": m, "context_window": window, "default": is}));
            }
        };
        if let Ok(m) = self.resolve("default") {
            add(m.to_string(), setup.providers.get(&m.provider).map_or(0, |p| p.context_window));
        }
        for (name, window, names, problem) in futures::future::join_all(ask).await {
            names.into_iter().for_each(|m| add(format!("{name}/{m}"), window));
            problems.extend(problem);
        }
        (out, problems)
    }

    pub fn stats(&self) -> Vec<ProviderStats> {
        let stats = self.stats.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let breakers = self.breakers.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = vec![];
        let gates = self.gates.lock().unwrap_or_else(|e| e.into_inner());
        for (name, cfg) in &self.setup().providers {
            let (free, queued) = gates.get(name).map_or((0, 0), Gate::load);
            let limit = cfg.max_concurrency.max(1);
            let models: Vec<ModelStats> = stats
                .iter()
                .filter(|((p, _), _)| p == name)
                .map(|((_, m), s)| ModelStats { model: m.clone(), ..s.clone() })
                .collect();
            let open = breakers.get(name).and_then(|b| b.open_until).is_some_and(|t| t > Instant::now());
            let state = if open {
                "paused"
            } else if models.is_empty() {
                "unused"
            } else {
                "ok"
            };
            out.push(ProviderStats {
                provider: name.clone(),
                active: limit.saturating_sub(free),
                queued,
                limit,
                state: state.into(),
                models,
            });
        }
        out
    }

    /// Whether a provider is paused, and whether it was and has not answered
    /// since. Then the next failure pauses it again.
    fn state(&self, provider: &str) -> (bool, bool) {
        let b = self.breakers.lock().unwrap_or_else(|e| e.into_inner());
        let Some(b) = b.get(provider) else { return (false, false) };
        (b.open_until.is_some_and(|t| t > Instant::now()), b.failures >= BREAKER_FAILURES)
    }

    fn record_failure(&self, provider: &str) {
        let mut b = self.breakers.lock().unwrap_or_else(|e| e.into_inner());
        let b = b.entry(provider.into()).or_default();
        b.failures += 1;
        if b.failures >= BREAKER_FAILURES {
            b.open_until = Some(Instant::now() + BREAKER_OPEN);
            tracing::warn!(provider, "circuit opened after repeated failures");
        }
    }
}

/// Exponential backoff with jitter; a server-provided delay wins.
fn backoff(attempt: u32, err: &ProviderError) -> Duration {
    if let Some(d) = err.retry_after() {
        return d.min(MAX_DELAY);
    }
    let base = Duration::from_millis(500) * 2u32.pow(attempt.min(7));
    // The clock's low bits are random enough to spread clients out.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    base.min(MAX_DELAY).mul_f64(0.75 + f64::from(nanos % 1000) / 2000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router(extra: &str, script: &str) -> (ModelRouter, tempfile_dir::Dir) {
        let dir = tempfile_dir::Dir::new();
        let f = dir.0.join("s.json");
        std::fs::write(&f, script).unwrap();
        let src = format!(
            "[model]\nprovider='a'\nname='m'\n{extra}\n[providers.a]\nkind='mock'\nmax_retries=2\nscript='{}'\n[providers.b]\nkind='mock'\n",
            f.display()
        );
        (ModelRouter::new(Config::parse_toml(&src, &f).unwrap()), dir)
    }
    mod tempfile_dir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Self {
                let p = std::env::temp_dir().join(healix_core::new_id("t"));
                std::fs::create_dir_all(&p).unwrap();
                Self(p)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    fn ask(s: &str) -> ChatRequest {
        ChatRequest { messages: vec![Message::user(s)], ..Default::default() }
    }

    #[tokio::test]
    async fn retries_then_succeeds() {
        let (r, _d) = router("", r#"[{"when":"x","error":"rate_limit","error_times":2,"text":"ok"}]"#);
        let retries = Mutex::new(0);
        let sink = |e| {
            if let StreamEvent::Retry { .. } = e {
                *retries.lock().unwrap() += 1;
            }
        };
        let out = r.chat("default", ask("x"), &sink, &CancellationToken::new()).await.unwrap();
        assert_eq!((out.text.as_str(), *retries.lock().unwrap()), ("ok", 2));
    }

    #[test]
    fn ten_retries_with_growing_pauses() {
        let max = healix_core::config::ProviderConfig::default().max_retries;
        assert_eq!(max, 10);
        let e = ProviderError::Unavailable("x".into());
        let waits: Vec<f64> = (0..max).map(|n| backoff(n, &e).as_secs_f64()).collect();
        for (n, w) in waits.iter().enumerate() {
            let base = (0.5 * 2f64.powi(n as i32)).min(60.0);
            assert!((base * 0.75..=base * 1.25).contains(w), "{waits:?}");
        }
        assert!(waits.iter().sum::<f64>() < 400.0, "{waits:?}");
    }

    #[tokio::test]
    async fn falls_back_on_outage_but_not_on_bad_requests() {
        let s = r#"[{"when":"x","error":"rate_limit"},{"when":"y","error":"context"}]"#;
        let (r, _d) = router("fallback=['b/other']", s);
        let c = CancellationToken::new();
        assert_eq!(r.chat("default", ask("x"), &|_| {}, &c).await.unwrap().model, "mock/other");
        assert!(matches!(r.chat("default", ask("y"), &|_| {}, &c).await, Err(ProviderError::ContextTooLong(_))));
    }

    async fn retries(r: &ModelRouter, text: &str) -> (Result<ChatResponse, ProviderError>, u32) {
        let n = Mutex::new(0);
        let sink = |e| *n.lock().unwrap() += u32::from(matches!(e, StreamEvent::Retry { .. }));
        let out = r.chat("default", ask(text), &sink, &CancellationToken::new()).await;
        (out, n.into_inner().unwrap())
    }

    /// Orders: the first model fails; it is paused; its pause is over and it
    /// fails or answers again; the other one is paused itself.
    #[tokio::test]
    async fn another_model_is_asked_soon() {
        let s = r#"[{"when":"x","error":"rate_limit"},{"when":"z","text":"back"}]"#;
        let (r, d) = router("fallback=['b/other']", s);
        let more = |r: ModelRouter| {
            let mut c = r.setup().providers.clone();
            c.values_mut().for_each(|p| p.max_retries = 10);
            c.get_mut("b").unwrap().script = Some(d.0.join("b.json"));
            let model = r.setup().model.clone();
            ModelRouter::new(Config { providers: c, model, ..Default::default() })
        };
        std::fs::write(d.0.join("b.json"), r#"[{"when":"x","text":"b"}]"#).unwrap();
        let r = more(r);
        for _ in 0..BREAKER_FAILURES {
            let (out, n) = retries(&r, "x").await;
            assert_eq!((out.unwrap().text.as_str(), n), ("b", FOLLOWED_RETRIES));
        }
        assert_eq!(retries(&r, "x").await.1, 0, "it is paused");
        let over = || {
            let mut all = r.breakers.lock().unwrap();
            all.get_mut("a").unwrap().open_until = Some(Instant::now());
        };
        for _ in 0..2 {
            over();
            let (out, n) = retries(&r, "x").await;
            assert_eq!((out.unwrap().text.as_str(), n), ("b", 0), "one try after a pause");
            assert!(r.stats()[0].state == "paused");
        }
        over();
        assert_eq!(retries(&r, "z").await.0.unwrap().text, "back");
        assert_eq!(retries(&r, "x").await.1, FOLLOWED_RETRIES, "as at the beginning");
        // The other one cannot answer now, so this one is all there is.
        r.breakers
            .lock()
            .unwrap()
            .insert("b".into(), Breaker { failures: 9, open_until: Some(Instant::now() + BREAKER_OPEN) });
        let (out, n) = retries(&r, "x").await;
        assert!(out.is_err());
        assert_eq!(n, 10);
    }

    #[tokio::test]
    async fn breaker_opens_after_repeated_failures() {
        let (r, _d) = router("", r#"[{"when":"x","error":"rate_limit"}]"#);
        let c = CancellationToken::new();
        for _ in 0..BREAKER_FAILURES {
            assert!(matches!(r.chat("default", ask("x"), &|_| {}, &c).await, Err(ProviderError::RateLimited { .. })));
        }
        assert!(matches!(r.chat("default", ask("x"), &|_| {}, &c).await, Err(ProviderError::Unavailable(_))));
    }

    #[test]
    fn model_references_with_slashes() {
        let (r, _d) = router("tasks={report='b/big'}", "[]");
        assert_eq!(r.parse("Qwen/Qwen3").unwrap(), ModelRef { provider: "a".into(), model: "Qwen/Qwen3".into() });
        assert_eq!(r.resolve("report").unwrap().to_string(), "b/big");
        assert_eq!(r.resolve("investigate").unwrap().to_string(), "a/m");
        assert!(matches!(ModelRouter::new(Config::default()).resolve("x"), Err(ProviderError::NotConfigured(_))));
    }

    #[tokio::test]
    async fn changed_settings_are_used_without_a_restart() {
        let toml = |s: &str| Config::parse_toml(s, std::path::Path::new("x")).unwrap();
        let one = "[model]\nprovider='a'\nname='m'\n[providers.a]\nbase_url='http://127.0.0.1:1/v1'\nmodels=['m']\n";
        let r = ModelRouter::new(toml(one));
        let before = r.client("a").unwrap();
        assert!(r.parse("b/n").is_ok_and(|m| m.provider == "a"), "b is no provider yet");
        let two = format!("{one}[providers.b]\nbase_url='http://127.0.0.1:2/v1'\nmodels=['n']\n");
        assert!(r.reload(&toml(&two)).is_empty());
        assert_eq!(r.parse("b/n").unwrap().provider, "b");
        assert!(Arc::ptr_eq(&before, &r.client("a").unwrap()), "what did not change stays");
        assert_eq!(r.stats().len(), 2);
        let p = r.reload(&toml(&format!("{two}api_key='env:HEALIX_NOT_SET_ANYWHERE'\n")));
        assert!(p.len() == 1 && p[0].starts_with("b: "), "{p:?}");
        r.reload(&toml(one));
        assert!(r.client("b").is_err());
        let mut updated = toml(one);
        updated.providers.get_mut("a").unwrap().inherited_effort = Some("high".into());
        assert!(r.reload(&updated).is_empty());
        assert!(!Arc::ptr_eq(&before, &r.client("a").unwrap()), "apply inherited effort changes");
    }

    #[test]
    fn the_speed_counts_the_time_of_everything_that_was_written() {
        let (r, _d) = router("", "[]");
        let m = ModelRef { provider: "a".into(), model: "m".into() };
        let ms = Duration::from_millis;
        let text = || StreamEvent::Text("x".into());
        let thinks = |seen| StreamEvent::Thinking { seen };
        let speed = |events: &[(StreamEvent, u64)], output, took| {
            let clock = Clock::default();
            events.iter().for_each(|(e, at)| clock.saw(e, ms(*at)));
            let usage = Usage { output, ..Default::default() };
            let a = ChatResponse {
                text: "x".into(),
                tool_calls: vec![],
                stop: StopReason::End,
                usage,
                meta: serde_json::Value::Null,
                dropped: vec![],
                model: "m".into(),
            };
            r.measure(&m, &Ok(a), ms(took), &clock);
            r.stats()[0].models[0].tokens_per_sec.map(f64::round)
        };
        // Nothing to go by.
        assert_eq!(speed(&[(text(), 900)], 500, 1000), None, "all of it came at once");
        assert_eq!(speed(&[(thinks(false), 5000), (text(), 1000)], 500, 5000), None, "nobody knows when it thought");
        // 900 of these 1,000 tokens were thoughts before the first word.
        assert_eq!(speed(&[(thinks(true), 1000), (text(), 10_000)], 1000, 11_000), Some(100.0));
        assert_eq!(speed(&[(StreamEvent::ToolCall("exec".into()), 1000)], 1000, 11_000), Some(100.0), "only a call");
        // A short answer in a burst hardly counts.
        let after = speed(&[(text(), 1000)], 400, 1250).unwrap();
        assert!((100.0..150.0).contains(&after), "{after}");
    }
}
