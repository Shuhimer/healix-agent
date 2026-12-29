//! A CLI submission has an identity before it has a receipt. Never infer
//! rejection from a delay, a disconnect or a missing row during a write.
use crate::connect::{Exit, exit};
use anyhow::{Result, bail};
use healix_client::Link;
use healix_client::proto::{code, submitted_task};
use healix_core::{Lang, brand, new_id};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{sleep, timeout};

const NOTICE: Duration = Duration::from_secs(1);

/// Session creation can itself be waiting for the writer. Interrupting it
/// leaves at most an empty session. No task has been submitted yet.
pub async fn prepare<T>(lang: Lang, f: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::pin!(f);
    let mut warned = false;
    loop {
        tokio::select! {
            r = &mut f => return r,
            _ = sleep(NOTICE), if !warned => {
                warned = true;
                eprintln!("{}", lang.t("run.preparing_session"));
            }
            _ = healix_platform::sys::shutdown_signal() =>
                bail!(Exit(exit::INTERRUPTED, lang.t("run.not_submitted"))),
        }
    }
}

/// Chat owns its own keyboard and cancellation. Reuse the same receipt
/// check as run without listening for process signals or writing to stderr.
pub(crate) async fn prompt(link: &Link, lang: Lang, mut params: Value) -> Result<Value> {
    let request = new_id("req");
    let task = submitted_task(&request);
    params["request_id"] = json!(request);
    let session = params["session"].clone();
    let row = send(link, lang, params, &task).await?;
    if row["session"] != session || !session.is_string() {
        bail!(Exit(exit::UNREACHABLE, note(lang, "run.receipt_unknown", &task)));
    }
    Ok(row)
}

/// Send the prompt once. Only a read may be repeated after losing the answer.
async fn send(link: &Link, lang: Lang, params: Value, task: &str) -> Result<Value> {
    let Some(client) = link.live() else {
        bail!(Exit(exit::UNREACHABLE, lang.t("run.not_connected")));
    };
    match client.call("task.submit", params).await {
        Ok(t) if t["id"] == task => Ok(t),
        Ok(_) => bail!(Exit(exit::UNREACHABLE, note(lang, "run.receipt_unknown", task))),
        Err(e) if e.code == code::LOST || e.data["reason"] == "unknown_outcome" => {
            // A negative answer could race a delayed insert. Give a newly
            // reconnected link a short time to find the exact receipt.
            let find = async {
                for _ in 0..5 {
                    if let Ok(t) = link.get("task.get", json!({"id":task})).await
                        && t["id"] == task
                    {
                        return Some(t);
                    }
                    sleep(Duration::from_millis(250)).await;
                }
                None
            };
            match timeout(Duration::from_secs(3), find).await {
                Ok(Some(t)) => Ok(t),
                _ => bail!(Exit(exit::UNREACHABLE, note(lang, "run.receipt_unknown", task))),
            }
        }
        Err(e) => Err(e.into()),
    }
}

fn note(lang: Lang, key: &str, task: &str) -> String {
    lang.tf(key, &[("program", brand::BIN_NAME), ("task", task)])
}

pub async fn submit(link: &Link, lang: Lang, params: Value) -> Result<Value> {
    submit_until(link, lang, params, healix_platform::sys::shutdown_signal).await
}

async fn submit_until<F: Future<Output = ()>>(
    link: &Link,
    lang: Lang,
    mut params: Value,
    interrupt: impl Fn() -> F,
) -> Result<Value> {
    let request = new_id("req");
    let task = submitted_task(&request);
    params["request_id"] = json!(request);
    let receipt = send(link, lang, params, &task);
    tokio::pin!(receipt);
    let mut warned = false;
    let mut interrupted = false;
    loop {
        tokio::select! {
            r = &mut receipt => {
                if !interrupted {
                    return r;
                }
                // Never send a cancellation before the insert or for an
                // unrelated id. A positive response only means requested.
                let cancel = async {
                    if let Ok(t) = r && t["id"] == task {
                        return link.act_now("task.cancel", json!({"id":task})).await.is_ok();
                    }
                    false
                };
                let confirmed = matches!(timeout(Duration::from_secs(3), cancel).await, Ok(true));
                let key = if confirmed { "run.cancel_requested" } else { "run.cancel_uncertain" };
                bail!(Exit(exit::INTERRUPTED, note(lang, key, &task)));
            }
            _ = sleep(NOTICE), if !warned && !interrupted => {
                warned = true;
                eprintln!("{}", note(lang, "run.awaiting_receipt", &task));
            }
            _ = interrupt() => {
                if interrupted {
                    bail!(Exit(exit::INTERRUPTED, note(lang, "run.cancel_uncertain", &task)));
                }
                interrupted = true;
                eprintln!("{}", note(lang, "run.cancel_pending", &task));
            }
        }
    }
}

#[cfg(test)]
mod tests;
