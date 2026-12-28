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

#[tokio::test]
async fn what_a_service_said_wins_over_an_estimate() -> anyhow::Result<()> {
    let usage = |more: serde_json::Value| {
        let mut u = json!({"input": 1_000_000, "cached": 0, "output": 0});
        u.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        u
    };
    let h = Host::new(json!([]), |cfg| {
        let mut v = serde_json::to_value(&*cfg).unwrap();
        v["prices"] = json!({"mock/m":{"currency":"USD","input":1,"output":3,"cache_read":0.5,"cache_write":2}});
        *cfg = serde_json::from_value(v).unwrap();
    });
    let server = h.start(Mode::Standalone).await;
    let rt = &server.rt;
    let s = rt.create_session("chat", &h.a())?;
    let c = rt.sessions.create("subagent", &h.a(), s.permission(), Some(&s.id))?;
    let add = |id: &str, model: &str, more| rt.sessions.add_usage(id, model, &serde_json::from_value(usage(more))?);
    let link = link(&server, "person", Role::Operator).await;
    let cost = async || get(&link, "session.context", json!({"session": s.id})).await["cost"].clone();

    // Small amounts add up exactly, in the session and in what it started.
    for _ in 0..1000 {
        add(&s.id, "mock/m", json!({"cost_picousd": 100_000}))?;
        add(&c.id, "mock/m", json!({"cost_picousd": 200_000}))?;
    }
    let v = cost().await;
    assert_eq!((&v["amounts"], &v["reported"]), (&json!({"USD": 0.0003}), &json!(2000)), "{v}");
    assert_eq!((&v["estimated"], &v["unknown"], &v["unpriced"]), (&json!({}), &json!(0), &json!(0)), "{v}");

    // One without an amount is estimated, and the sum says so.
    add(&s.id, "mock/m", json!({}))?;
    let v = cost().await;
    assert_eq!((&v["amounts"]["USD"], &v["estimated"]["USD"]), (&json!(1.0003), &json!(1.0)), "{v}");
    let snap = get(&link, "daemon.snapshot", json!({})).await;
    let row = &snap["usage"][0];
    assert_eq!((&row["cost"], &row["requests"], &row["metered"]), (&v, &json!(2001), &json!(1)), "{row}");
    assert_eq!((&row["reported"], &row["reported_picousd"]), (&json!(2000), &json!(300_000_000)), "{row}");
    assert_eq!(row["input"], json!(2_001_000_000_u64), "tokens are counted either way");

    // Free models need no price. Others without one are named.
    add(&s.id, "mock/free", json!({"cost_picousd": 0}))?;
    add(&s.id, "mock/other", json!({}))?;
    let v = cost().await;
    assert_eq!(
        (&v["reported"], &v["unpriced"], &v["amounts"]["USD"]),
        (&json!(2001), &json!(1), &json!(1.0003)),
        "{v}"
    );

    // However much it is, the list can be read.
    for _ in 0..2 {
        rt.db.exec("UPDATE usage_daily SET reported_picousd=?1", [i64::MAX])?;
        add(&s.id, "mock/m", json!({"cost_picousd": 1}))?;
    }
    assert!(cost().await["amounts"]["USD"].as_f64().unwrap() > 9e6);
    get(&link, "daemon.snapshot", json!({})).await;
    server.shutdown().await;
    Ok(())
}
