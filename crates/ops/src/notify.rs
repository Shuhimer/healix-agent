//! Messages to people. Stored first, then delivered with retries.
use crate::{Ops, lock, text};
use anyhow::{Context, Result, bail};
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use healix_core::config::{ChannelConfig, ChannelKind, parse_severity};
use healix_core::i18n::Said;
use healix_core::redact::redact;
use healix_core::secret::resolve;
use healix_core::{Lang, brand, fmt_time, new_id, now, parse_time, text as tx};
use healix_platform::ExecSpec;
use healix_storage::rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a serious message (P0 to P2) is tried, and the longest pause.
const TRY_FOR: chrono::Duration = chrono::Duration::hours(24);
const LONGEST_PAUSE: i64 = 900;
/// The longest time until a channel that failed is tried with another message.
const PROBE: u64 = 60;
/// When the daemon ends: how long messages that are on their way may take.
const LAST: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
pub struct Message {
    pub severity: &'static str,
    /// Key of the text and its values, translated for each channel.
    pub title: (&'static str, Vec<(&'static str, String)>),
    pub body: String,
    pub incident: Option<String>,
    /// The same key is sent once within the configured time.
    pub dedup: String,
    /// Only these channels; empty means by severity.
    pub channels: Vec<String>,
    /// How long `dedup` counts, if not as configured.
    pub window: Option<Duration>,
}

/// What the database does not know of a message, because it could not be
/// written.
#[derive(Clone, Copy)]
pub(crate) enum Held {
    /// It has been sent and must not be sent again.
    Sent,
    /// It failed. The next attempt is not before this time.
    Until(Instant),
}

/// What is known of a channel since it took a message last.
#[derive(Default)]
struct Line {
    /// Failures in a row.
    fails: u32,
    /// Not before this time, except for messages that came after `failed`.
    until: Option<Instant>,
    failed: String,
    /// Those that failed, so that others have their turn: it may be the
    /// message and not the channel.
    tried: HashSet<String>,
}

struct Outcome {
    sent: bool,
    stored: bool,
    /// The channel exists, so its failure tells something about others.
    known: bool,
}

fn pause(tries: u64) -> i64 {
    5i64.saturating_mul(1 << tries.min(8)).min(LONGEST_PAUSE)
}

/// A monitor records the event in the same transaction as its destinations.
/// Zero affected rows means another handler already claimed the event.
type Record<'a> = dyn Fn(&Connection) -> healix_storage::rusqlite::Result<usize> + 'a;

impl Ops {
    fn lang(&self, c: &ChannelConfig) -> Lang {
        c.language.as_deref().and_then(Lang::parse).unwrap_or_else(|| self.rt.config.language.notification())
    }

    /// Store a message for every channel it concerns. Failing to do so must
    /// not stop what caused it.
    pub fn notify(&self, m: Message) {
        if let Err(e) = self.enqueue(&m, None) {
            tracing::error!("notification {:?}: {}", m.title.0, redact(&format!("{e:#}")));
        }
    }

    pub(crate) fn enqueue(&self, m: &Message, record: Option<&Record<'_>>) -> Result<()> {
        let c = &self.rt.config.notifications;
        let args: Vec<(&str, &str)> = m.title.1.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let level = parse_severity(m.severity).unwrap_or(4);
        let body = redact(&tx::strip_ansi(&m.body));
        let title = redact(&self.rt.config.language.notification().tf(m.title.0, &args));
        let window = m.window.map_or(c.dedup_secs, |w| w.as_secs());
        let since = fmt_time(chrono::Utc::now() - chrono::Duration::seconds(window as i64));
        let mut recipients = Vec::new();
        for (name, ch) in &c.channels {
            let wanted = if m.channels.is_empty() {
                level <= parse_severity(&ch.min_severity).unwrap_or(4)
            } else {
                m.channels.contains(name)
            };
            if !ch.enabled || !wanted {
                continue;
            }
            recipients.push((name, redact(&self.lang(ch).tf(m.title.0, &args))));
        }
        // A failed delivery may be relayed immediately. Publish all its
        // original destinations together so the relay sees the whole set.
        let at = now();
        let store = |db: &Connection| -> Result<bool> {
            if let Some(record) = record
                && record(db)? == 0
            {
                return Ok(false);
            }
            if recipients.is_empty() {
                return Ok(true);
            }
            let mut insert = db.prepare_cached(
                "INSERT INTO notifications(id,channel,severity,title,body,dedup_key,incident_id,next_attempt,created_at)
                 SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?8
                 WHERE ?6='' OR NOT EXISTS (
                   SELECT 1 FROM notifications WHERE channel=?2 AND dedup_key=?6 AND created_at>?9
                 )",
            )?;
            for (name, title) in &recipients {
                insert.execute(params![
                    new_id("ntf"),
                    name,
                    m.severity,
                    title,
                    body,
                    m.dedup,
                    m.incident,
                    at,
                    since
                ])?;
            }
            Ok(true)
        };
        if (record.is_some() || !recipients.is_empty()) && !self.rt.db.tx(store)? {
            return Ok(());
        }
        if !recipients.is_empty() {
            self.outbox.notify_one();
        }
        // Even without matching channels clients and hooks hear about a
        // committed event. An aborted write must leave both untouched.
        self.emit("notification.sent", json!({"severity": m.severity, "title": title, "incident_id": m.incident}));
        self.tell_hooks(m, &title, &body);
        Ok(())
    }

    /// Hooks of the operator hear of it too, also without any channel.
    fn tell_hooks(&self, m: &Message, title: &str, body: &str) {
        let key = m.title.0.trim_start_matches("notify.");
        let kind = match key.split('_').next().unwrap_or(key) {
            // The session tells of these itself.
            "task" | "approval" => return,
            "agent" => "message",
            k => k,
        };
        let lately = Duration::from_secs(self.rt.config.notifications.dedup_secs);
        {
            let mut told = crate::lock(&self.told);
            told.retain(|_, at| at.elapsed() < lately);
            if !m.dedup.is_empty() && told.insert(m.dedup.clone(), Instant::now()).is_some() {
                return;
            }
        }
        let input = json!({"notification_type": kind, "title": title, "message": body,
            "severity": m.severity, "incident_id": m.incident});
        self.rt.tell_hooks(None, "Notification", kind, None, input);
    }

    /// Every channel works by itself, one message after the other, so that one
    /// that takes long holds up only itself.
    pub(crate) async fn notification_engine(self: Arc<Self>) -> Result<()> {
        let mut lines: HashMap<String, Line> = HashMap::new();
        let mut busy = HashSet::new();
        let mut running = FuturesUnordered::new();
        loop {
            match self.next_messages(&lines, &busy) {
                Ok(next) => {
                    for n in next {
                        // It stays in the list of what is to be sent.
                        let Some(pass) = self.rt.gate.try_enter() else { break };
                        let channel = text(&n, "channel").to_string();
                        let fails = lines.entry(channel.clone()).or_default().fails;
                        busy.insert(channel.clone());
                        let me = &self;
                        running.push(async move {
                            let _pass = pass;
                            let id = text(&n, "id").to_string();
                            let again = lock(&me.held).contains_key(&id);
                            (channel, me.deliver(&n, fails + 1).await, id, again)
                        });
                    }
                }
                // Those that are on their way would be sent twice.
                Err(e) if !running.is_empty() => tracing::error!("reading what is to be sent: {e:#}"),
                Err(e) => return Err(e),
            }
            tokio::select! {
                _ = self.stop.cancelled() => break,
                _ = self.outbox.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                Some((channel, o, id, again)) = running.next() => {
                    let line = lines.entry(channel.clone()).or_default();
                    busy.remove(&channel);
                    if o.sent {
                        *line = Line::default();
                    } else if o.known && self.rt.config.notifications.max_retries > 0 {
                        line.fails += 1;
                        line.tried.insert(id);
                        line.failed = now();
                        line.until = Some(Instant::now() + Duration::from_secs((1 << (line.fails - 1).min(6)).min(PROBE)));
                    }
                    if again && !o.stored {
                        // Trying at once would not mend the database.
                        line.failed = now();
                        line.until = line.until.max(Some(Instant::now() + Duration::from_secs(2)));
                    }
                }
            }
        }
        let _ = tokio::time::timeout(LAST, async { while running.next().await.is_some() {} }).await;
        Ok(())
    }

    /// The next message for each channel that is not at work: the most severe,
    /// then the oldest. After a failure only one for a time, and rather one
    /// that has not failed; one that came since is a reason to try at once.
    fn next_messages(&self, lines: &HashMap<String, Line>, busy: &HashSet<String>) -> Result<Vec<Value>> {
        let db = &self.rt.db;
        let sql = "SELECT DISTINCT channel FROM notifications WHERE status='pending' AND next_attempt<=?1";
        let mut out = vec![];
        for c in db.rows(sql, [now()])? {
            let channel = text(&c, "channel");
            if busy.contains(channel) {
                continue;
            }
            let none = Line::default();
            let line = lines.get(channel).unwrap_or(&none);
            let waits = line.until.is_some_and(|t| t > Instant::now());
            let since = if waits { line.failed.as_str() } else { "" };
            let held = lock(&self.held).clone();
            let ids = db.rows(
                "SELECT id FROM notifications WHERE status='pending' AND next_attempt<=?1 AND channel=?2 AND created_at>?3
                 ORDER BY severity, created_at LIMIT ?4",
                params![now(), channel, since, (1 + held.len() + line.tried.len()) as i64],
            )?;
            let ids: Vec<_> = ids.iter().map(|r| text(r, "id")).collect();
            let fresh = ids.iter().find(|i| !held.contains_key(**i) && !line.tried.contains(**i));
            let again = || {
                ids.iter().find(|i| match held.get(**i) {
                    Some(Held::Until(t)) => *t <= Instant::now(),
                    Some(Held::Sent) => true,
                    None => !waits,
                })
            };
            if let Some(id) = fresh.or_else(again) {
                out.extend(db.row("SELECT * FROM notifications WHERE id=?1", [id])?);
            }
        }
        Ok(out)
    }

    /// `fails` is how often the channel has failed in a row, if it does now.
    async fn deliver(&self, n: &Value, fails: u32) -> Outcome {
        let (id, channel) = (text(n, "id"), text(n, "channel"));
        let tries = n["attempts"].as_u64().unwrap_or(0) + 1;
        let known = self.rt.config.notifications.channels.get(channel);
        let sent = matches!(lock(&self.held).get(id), Some(Held::Sent));
        let r = match known {
            _ if sent => Ok(()),
            Some(c) => match tokio::time::timeout(Duration::from_secs(30), self.send(c, n)).await {
                Ok(r) => r,
                Err(_) => Err(anyhow::anyhow!("no answer within 30s")),
            },
            None => Err(anyhow::anyhow!("the channel is no longer configured")),
        };
        let ok = r.is_ok();
        let held = match r {
            Ok(()) => Held::Sent,
            Err(_) => Held::Until(Instant::now() + Duration::from_secs(pause(tries) as u64)),
        };
        let r = match r {
            Ok(()) => self.rt.db.exec(
                "UPDATE notifications SET status='delivered', attempts=?2, delivered_at=?3, last_error=NULL WHERE id=?1",
                params![id, tries as i64, now()],
            ),
            Err(e) => {
                let over = known.is_none() || self.given_up(n, tries) || self.outlasted(n, fails);
                let next = fmt_time(chrono::Utc::now() + chrono::Duration::seconds(pause(tries)));
                let why = redact(&format!("{e:#}"));
                tracing::warn!(channel, tries, "notification not delivered: {e:#}");
                self.rt.db.tx(|c| {
                    if over && n["relayed"] != 1 && level(n) <= 2 {
                        self.relay(c, n)?;
                    }
                    if known.is_some() {
                        self.give_up_others(c, n, fails, &why)?;
                    }
                    Ok(c.execute(
                        "UPDATE notifications SET status=?2, attempts=?3, next_attempt=?4, last_error=?5 WHERE id=?1",
                        params![id, if over { "failed" } else { "pending" }, tries as i64, next, why],
                    )?)
                })
            }
        };
        match r {
            Ok(_) => lock(&self.held).remove(id),
            Err(e) => {
                tracing::error!("what became of a notification cannot be stored: {e:#}");
                lock(&self.held).insert(id.into(), held)
            }
        };
        Outcome { sent: ok, stored: !lock(&self.held).contains_key(id), known: known.is_some() }
    }

    /// Whether a channel has failed for as long as this message may be tried.
    /// Most have no try of their own while it is silent.
    fn outlasted(&self, n: &Value, fails: u32) -> bool {
        let max = self.rt.config.notifications.max_retries;
        let own = chrono::Duration::seconds((1..=u64::from(max)).map(pause).sum());
        let most = if level(n) > 2 { own } else { own.max(TRY_FOR) };
        max > 0 && fails > max && parse_time(text(n, "created_at")).is_none_or(|t| chrono::Utc::now() - t > most)
    }

    /// What waits for the same channel, and has waited for too long.
    fn give_up_others(&self, c: &Connection, n: &Value, fails: u32, why: &str) -> Result<()> {
        if fails <= self.rt.config.notifications.max_retries {
            return Ok(());
        }
        let mut q = c.prepare(
            "SELECT id,channel,severity,title,body,dedup_key,incident_id,created_at,relayed FROM notifications
             WHERE status='pending' AND channel=?1 AND id<>?2 ORDER BY created_at LIMIT 500",
        )?;
        let others = q.query_map([text(n, "channel"), text(n, "id")], |r| {
            let s = |i| r.get::<_, Option<String>>(i);
            Ok(json!({"id": s(0)?, "channel": s(1)?, "severity": s(2)?, "title": s(3)?, "body": s(4)?,
                "dedup_key": s(5)?, "incident_id": s(6)?, "created_at": s(7)?, "relayed": r.get::<_, i64>(8)?}))
        })?;
        for o in others.collect::<healix_storage::rusqlite::Result<Vec<_>>>()? {
            if !self.outlasted(&o, fails) {
                continue;
            }
            if o["relayed"] != 1 && level(&o) <= 2 {
                self.relay(c, &o)?;
            }
            c.execute(
                "UPDATE notifications SET status='failed', last_error=?2 WHERE id=?1",
                params![text(&o, "id"), why],
            )?;
        }
        Ok(())
    }

    /// An outage is often what an alarm is about, so serious ones are tried for
    /// a day. Without any retries in the configuration there are none.
    fn given_up(&self, n: &Value, tries: u64) -> bool {
        let max = u64::from(self.rt.config.notifications.max_retries);
        let old = || parse_time(text(n, "created_at")).is_none_or(|t| chrono::Utc::now() - t > TRY_FOR);
        tries > max && (max == 0 || level(n) > 2 || old())
    }

    /// Tell those that another channel reaches. Which hear of it: the channels
    /// for this severity, or any if there is none. A channel that had the
    /// message itself hears only once a day that the other one is silent.
    fn relay(&self, c: &Connection, n: &Value) -> Result<()> {
        let from = text(n, "channel");
        let others = || self.rt.config.notifications.channels.iter().filter(|(k, c)| *k != from && c.enabled);
        let mut to: Vec<_> =
            others().filter(|(_, c)| level(n) <= parse_severity(&c.min_severity).unwrap_or(4)).collect();
        if to.is_empty() {
            // The log reaches nobody who does not look.
            to = others().collect();
            to.sort_by_key(|(_, c)| matches!(c.kind, ChannelKind::Console));
            to.truncate(1);
        }
        for (name, ch) in to {
            let has = |key: &str, since: &str| -> Result<bool> {
                Ok(c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM notifications WHERE channel=?1 AND dedup_key=?2 AND created_at>=?3)",
                    [name, key, since],
                    |r| r.get(0),
                )?)
            };
            let mut key = format!("undelivered:{}", text(n, "id"));
            let near = parse_time(text(n, "created_at")).map(|t| fmt_time(t - chrono::Duration::minutes(5)));
            if !text(n, "dedup_key").is_empty() && has(text(n, "dedup_key"), &near.unwrap_or_default())? {
                key = format!("undelivered:{from}");
            }
            if has(&key, &fmt_time(chrono::Utc::now() - TRY_FOR))? {
                continue;
            }
            let title = self.lang(ch).tf("notify.undelivered", &[("channel", from), ("title", text(n, "title"))]);
            c.execute(
                "INSERT INTO notifications(id,channel,severity,title,body,dedup_key,incident_id,next_attempt,created_at,relayed)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8,1)",
                params![new_id("ntf"), name, text(n, "severity"), title, text(n, "body"), key, n["incident_id"].as_str(), now()],
            )?;
        }
        Ok(())
    }

    pub async fn test_channel(&self, name: &str) -> Result<Value> {
        let c = self
            .rt
            .config
            .notifications
            .channels
            .get(name)
            .with_context(|| Said::new("e.there_is_no_channel").with("name", format!("{:?}", name)))?;
        let l = self.lang(c);
        let n = json!({"id": new_id("ntf"), "severity": "P4", "title": l.t("notify.test"), "body": l.t("notify.test_body"), "created_at": now()});
        tokio::time::timeout(Duration::from_secs(30), self.send(c, &n))
            .await
            .context(Said::new("e.no_answer_within_30s"))??;
        Ok(json!({"channel": name, "delivered": true}))
    }

    async fn send(&self, c: &ChannelConfig, n: &Value) -> Result<()> {
        let host = &self.rt.host.hostname;
        let (title, body) = (text(n, "title"), text(n, "body"));
        let head = format!("[{host}] {title}");
        let plain = if body.is_empty() { head.clone() } else { format!("{head}\n{body}") };
        match &c.kind {
            ChannelKind::Console => {
                tracing::info!(target: "notification", severity = text(n, "severity"), "{}", plain.replace('\n', " | "));
                Ok(())
            }
            ChannelKind::Desktop => desktop(&head, body).await,
            ChannelKind::Webhook { url, headers } => {
                let mut h = vec![];
                for (k, v) in headers {
                    h.push((k.clone(), resolve(v)?));
                }
                let v = json!({"id": n["id"], "source": brand::BIN_NAME, "host": host, "severity": n["severity"], "title": title, "body": body,
                    "incident_id": n["incident_id"], "created_at": n["created_at"]});
                post(&resolve(url)?, &h, &v).await.map(|_| ())
            }
            ChannelKind::Slack { url } => {
                post(&resolve(url)?, &[], &json!({"text": tx::truncate_middle(&plain, 35_000).0})).await.map(|_| ())
            }
            ChannelKind::Teams { url } => {
                let card = json!({"type": "message", "attachments": [{"contentType": "application/vnd.microsoft.card.adaptive", "content": {
                    "$schema": "http://adaptivecards.io/schemas/adaptive-card.json", "type": "AdaptiveCard", "version": "1.4", "body": [
                        {"type": "TextBlock", "text": head, "weight": "Bolder", "wrap": true},
                        {"type": "TextBlock", "text": tx::truncate_middle(body, 15_000).0, "wrap": true}]}}]});
                post(&resolve(url)?, &[], &card).await.map(|_| ())
            }
            ChannelKind::Telegram { token, chat_id, api_base } => {
                let base = api_base.as_deref().unwrap_or("https://api.telegram.org").trim_end_matches('/');
                let short: String = plain.chars().take(4000).collect();
                let v = post(
                    &format!("{base}/bot{}/sendMessage", resolve(token)?),
                    &[],
                    &json!({"chat_id": chat_id, "text": short}),
                )
                .await?;
                if v["ok"] == false {
                    bail!("Telegram: {}", text(&v, "description"));
                }
                Ok(())
            }
            ChannelKind::Email { host: server, port, from, to, username, password, security } => {
                use lettre::message::header::ContentType;
                use lettre::transport::smtp::authentication::Credentials;
                use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
                healix_providers::ensure_tls();
                let mut m =
                    lettre::Message::builder().from(from.parse()?).subject(&head).header(ContentType::TEXT_PLAIN);
                for t in to {
                    m = m.to(t.parse()?);
                }
                let m = m.body(if body.is_empty() { title.to_string() } else { body.to_string() })?;
                type Smtp = AsyncSmtpTransport<Tokio1Executor>;
                let mut b = match security.as_deref() {
                    Some("tls") => Smtp::relay(server)?,
                    Some("none") => Smtp::builder_dangerous(server),
                    _ => Smtp::starttls_relay(server)?,
                };
                if let Some(p) = port {
                    b = b.port(*p);
                }
                if let (Some(u), Some(p)) = (username, password) {
                    b = b.credentials(Credentials::new(u.clone(), resolve(p)?));
                }
                b.timeout(Some(Duration::from_secs(20))).build().send(m).await?;
                Ok(())
            }
        }
    }
}

fn level(n: &Value) -> u8 {
    parse_severity(text(n, "severity")).unwrap_or(4)
}

/// URLs of chat services contain their credentials, so errors never show them.
async fn post(url: &str, headers: &[(String, String)], v: &Value) -> Result<Value> {
    let mut r = healix_providers::http_client().build()?.post(url).json(v).timeout(Duration::from_secs(20));
    for (k, v) in headers {
        r = r.header(k, v);
    }
    let r = r.send().await.map_err(|e| anyhow::Error::from(e.without_url()))?;
    let s = r.status();
    let body = r.text().await.unwrap_or_default();
    if !s.is_success() {
        bail!("HTTP {s}: {}", tx::fit(&body, 200));
    }
    Ok(serde_json::from_str(&body).unwrap_or_default())
}

async fn desktop(title: &str, body: &str) -> Result<()> {
    let body: String = body.chars().take(400).collect();
    let mut spec = if cfg!(windows) {
        // Values travel in the environment, never as script text.
        let script = "$ErrorActionPreference='Stop';\
            [void][Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime];\
            $x=[Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02);\
            $t=$x.GetElementsByTagName('text');[void]$t.Item(0).AppendChild($x.CreateTextNode($env:HX_TITLE));[void]$t.Item(1).AppendChild($x.CreateTextNode($env:HX_BODY));\
            $id='{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe';\
            [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($id).Show([Windows.UI.Notifications.ToastNotification]::new($x))";
        ExecSpec::new("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script])
    } else if cfg!(target_os = "macos") {
        ExecSpec::new(
            "osascript",
            ["-e", "display notification (system attribute \"HX_BODY\") with title (system attribute \"HX_TITLE\")"],
        )
    } else {
        ExecSpec::new("notify-send", ["--", title, &body])
    };
    spec.env = vec![("HX_TITLE".into(), title.into()), ("HX_BODY".into(), body)];
    spec.timeout = Duration::from_secs(15);
    let o = spec.run(&Default::default()).await?;
    if !o.success() {
        bail!("{}: {}", o.status_line(), tx::fit(o.stderr.trim(), 200));
    }
    Ok(())
}
