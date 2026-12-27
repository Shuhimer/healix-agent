mod common;
use common::*;
use healix_client::Role;
use healix_server::Mode;
use serde_json::json;

#[tokio::test]
async fn session_and_daily_cost_include_each_child_and_summary_once() -> anyhow::Result<()> {
    let h = Host::new(
        json!([{"text":"summary","usage":{"input":1000000,"cached":200000,"cache_write":300000,"output":100000}}]),
        |cfg| {
            let mut v = serde_json::to_value(&*cfg).unwrap();
            v["prices"] = json!({"mock/m":{"currency":"USD","input":1,"output":3,"cache_read":0.5,"cache_write":2},"mock/e":{"currency":"EUR","input":1,"output":3,"cache_read":0.5,"cache_write":2}});
            *cfg = serde_json::from_value(v).unwrap();
        },
    );
    let server = h.start(Mode::Standalone).await;
    let rt = &server.rt;
    let s = rt.create_session("chat", &h.a())?;
    let c = rt.sessions.create("subagent", &h.a(), s.permission(), Some(&s.id))?;
    let u = serde_json::from_value(json!({"input":1000000,"cached":200000,"cache_write":300000,"output":100000}))?;
    rt.sessions.add_usage(&c.id, "mock/m", &u)?;
    for n in 0..12 {
        for row in [json!({"role":"user","text":format!("go {n}")}), json!({"role":"assistant","text":"answer"})] {
            rt.sessions.append(&s.id, &serde_json::from_value(row)?)?;
        }
    }
    healix_agent::context::compact(rt, &s, "default", Some(""), &tokio_util::sync::CancellationToken::new())
        .await?
        .unwrap();
    assert_eq!(rt.sessions.get(&s.id)?.input_tokens, 1_000_000);
    let link = link(&server, "person", Role::Operator).await;
    let ctx = get(&link, "session.context", json!({"session":s.id})).await;
    assert_eq!(ctx["cost"]["amounts"]["USD"], 3.0, "{ctx}");
    let total: healix_core::cost::Cost = serde_json::from_value(ctx["cost"].clone())?;
    assert_eq!(total.usd(), Some(3.0));
    rt.sessions.add_usage(&c.id, "mock/other", &u)?;
    rt.sessions.add_usage(&s.id, "mock/m", &Default::default())?;
    let ctx = get(&link, "session.get", json!({"session":s.id})).await;
    assert_eq!(ctx["cost"]["unpriced"], 1);
    assert_eq!(ctx["cost"]["unknown"], 1);
    let snap = get(&link, "daemon.snapshot", json!({})).await;
    assert_eq!(snap["usage"][0]["cost"]["amounts"]["USD"], 3.0);
    assert_eq!(snap["usage"][0]["cost"]["unknown"], 1);
    assert_eq!(snap["usage"][1]["cost"]["unpriced"], 1);
    rt.sessions.add_usage(&s.id, "mock/e", &u)?;
    let ctx = get(&link, "session.context", json!({"session":s.id})).await;
    let mixed: healix_core::cost::Cost = serde_json::from_value(ctx["cost"].clone())?;
    assert_eq!(mixed.amounts["USD"], 3.);
    assert_eq!(mixed.amounts["EUR"], 1.5);
    assert!(mixed.usd().is_none());
    assert!(mixed.show(healix_core::Lang::Ko).contains("단가 없음"));
    server.shutdown().await;
    Ok(())
}
