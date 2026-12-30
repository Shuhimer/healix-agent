//! Individual command control is bound to a running invocation and its controller.
mod common;

use common::*;
use healix_client::Role;
use healix_server::Mode;
use serde_json::json;
use std::time::Duration;

#[cfg(unix)]
#[tokio::test]
async fn operator_commands_stream_and_stop_independently() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let client = link(&s, "me", Role::Operator).await;
    let other = link(&s, "other", Role::Operator).await;
    let sid = id(&act(&client, "session.create", json!({"cwd":h.a()})).await);
    let scope = json!({"session":sid});
    act(&client, "session.control", scope.clone()).await;
    assert_eq!(get(&client, "command.active", scope.clone()).await["items"], json!([]));
    let run = |cmd: &str| {
        let l = client.clone();
        let p = json!({"session":sid,"command":cmd});
        tokio::spawn(async move { act(&l, "session.shell", p).await })
    };
    std::fs::write(h.a().join("big"), "hello\n".repeat(14000) + "sk-testfakecredentials123456789\n마지막\n").unwrap();
    let mut previews = client
        .live()
        .unwrap()
        .subscribe(
            &healix_client::Filter { session: sid.clone(), kinds: vec!["command.output".into()], ..Default::default() },
            0,
        )
        .await
        .unwrap();
    let one = run("cat big; sleep 30");
    let two = run("sleep 30");
    let mut first = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let active = get(&client, "command.active", scope.clone()).await;
            let items = active["items"].as_array().unwrap();
            if items.len() == 2
                && let Some(item) = items.iter().find(|v| v["tail"].as_str().unwrap().contains("마지막"))
            {
                break item.clone();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert!(first["partial"] == true && first["operator"] == true && first["bytes"].as_u64().unwrap() > 65536);
    assert!(!first.to_string().contains("fakecredentials") && first["tail"].as_str().unwrap().len() <= 65536);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = previews.next().await.unwrap();
            assert_eq!(event.seq, 0);
            assert!(!event.payload.to_string().contains("fakecredentials"));
            if event.payload["chunk"].as_str().unwrap().contains("마지막") {
                break;
            }
        }
    })
    .await
    .unwrap();
    first["session"] = json!(sid);
    first.as_object_mut().unwrap().remove("tail");
    for key in ["host_id", "session_id", "task_id", "attempt_id", "call_id"] {
        let mut stale = first.clone();
        stale[key] = json!("wrong");
        assert!(client.act("command.stop", stale).await.is_err(), "{key}");
    }
    assert!(other.act("command.stop", first.clone()).await.is_err());
    assert_eq!(act(&client, "command.stop", first.clone()).await["requested"], true);
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), one).await.unwrap().unwrap()["ok"], false);
    assert!(client.act("command.stop", first).await.is_err());
    assert!(!two.is_finished());
    assert_eq!(get(&client, "command.active", scope.clone()).await["items"].as_array().unwrap().len(), 1);
    act(&client, "session.interrupt", scope.clone()).await;
    assert_eq!(two.await.unwrap()["ok"], false);
    assert_eq!(get(&client, "command.active", scope).await["items"], json!([]));
    assert_eq!(s.rt.db.count("SELECT count(*) FROM session_events WHERE kind='command.finished'", []).unwrap(), 2);
    assert_eq!(s.rt.db.count("SELECT count(*) FROM session_events WHERE kind='command.output'", []).unwrap(), 0);
    s.shutdown().await;
}

#[tokio::test]
async fn stopping_an_exec_leaves_its_task_running_and_requires_current_control() {
    let h = Host::new(
        json!([
            {"step":0,"tool_calls":[call("exec",sleeper(30))]},
            {"step":1,"text":"checked"}
        ]),
        |c| c.policy.profile = healix_core::config::Profile::Autonomous,
    );
    let s = h.start(Mode::Standalone).await;
    let l = link(&s, "owner", Role::Operator).await;
    let other = link(&s, "second", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd":h.a(),"permission":"autonomous"})).await);
    let scope = json!({"session":sid});
    act(&l, "session.control", scope.clone()).await;
    let task = id(&act(&l, "task.submit", json!({"session":sid,"prompt":"inspect"})).await);
    let mut target = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let item = get(&l, "command.active", scope.clone()).await["items"][0].clone();
            if item["task_id"] == task {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(target["tool"] == "exec" && target["operator"] == false);
    // The Windows sleeper writes ping output immediately.
    if cfg!(windows) {
        assert!(target["bytes"].is_u64());
    } else {
        assert_eq!(target["bytes"], 0);
    }
    target["session"] = json!(sid);
    act(&other, "session.control", json!({"session":sid,"takeover":true})).await;
    assert!(l.act("command.stop", target.clone()).await.is_err());
    act(&other, "command.stop", target).await;
    until(&other, &task, &["completed"]).await;
    assert_eq!(get(&other, "command.active", scope).await["items"], json!([]));
    let events = events(&other.live().unwrap(), &sid, 0, "command.finished").await;
    assert_eq!(events.last().unwrap().payload["cancelled"], true);
    let prev = events.last().unwrap().seq;
    let result = common::events(&other.live().unwrap(), &sid, prev, "tool.failed").await;
    assert_eq!(result.last().unwrap().payload["attempt_id"], events.last().unwrap().payload["attempt_id"]);
    s.shutdown().await;
}

#[tokio::test]
async fn move_a_running_command_once_under_its_current_lease() {
    let h = Host::new(
        json!([
            {"step":0,"tool_calls":[call("exec",sleeper(30))]},
            {"step":1,"text":"next turn"}
        ]),
        |c| c.policy.profile = healix_core::config::Profile::Autonomous,
    );
    let s = h.start(Mode::Standalone).await;
    let owner = link(&s, "owner", Role::Operator).await;
    let observer = link(&s, "other", Role::Operator).await;
    let sid = id(&act(&owner, "session.create", json!({"cwd":h.a(),"permission":"autonomous"})).await);
    let scope = json!({"session":sid});
    act(&owner, "session.control", scope.clone()).await;
    let task = id(&act(&owner, "task.submit", json!({"session":sid,"prompt":"inspect"})).await);
    let mut p = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let item = get(&owner, "command.active", scope.clone()).await["items"][0].clone();
            if item["task_id"] == task {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(p["movable"], true);
    p["session"] = json!(sid);
    for key in ["host_id", "instance_id", "task_id", "call_id", "session_id", "attempt_id"] {
        let mut stale = p.clone();
        stale[key] = json!("wrong");
        assert!(owner.act("command.background", stale).await.is_err(), "{key}");
    }
    assert!(observer.act("command.background", p.clone()).await.is_err());
    let reply = act(&owner, "command.background", p.clone()).await;
    let job = reply["id"].as_str().unwrap();
    assert!(job.starts_with("proc_"));
    until(&owner, &task, &["completed"]).await;
    assert_eq!(act(&owner, "command.background", p.clone()).await["id"], job);
    assert!(owner.act("command.stop", p).await.is_err());
    let active = get(&owner, "command.active", scope.clone()).await;
    assert_eq!(active["items"], json!([]));
    assert_eq!(active["background"].as_array().unwrap().len(), 1);
    assert_eq!(active["background"][0]["id"], job);
    assert_eq!(active["background"][0]["running"], true);
    let moved = events(&owner.live().unwrap(), &sid, 0, "command.moved").await;
    assert_eq!(s.rt.db.count("SELECT count(*) FROM session_events WHERE kind='command.moved'", []).unwrap(), 1);
    assert_eq!(moved.last().unwrap().payload["id"], job);
    s.shutdown().await;
    assert!(!s.rt.procs.status(job).unwrap().running);
}

#[cfg(unix)]
#[tokio::test]
async fn moving_a_shell_keeps_its_original_bytes_and_children_under_one_job() {
    let h = Host::new(json!([]), |_| {});
    let s = h.start(Mode::Daemon).await;
    let l = link(&s, "owner", Role::Operator).await;
    let other = link(&s, "second", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd":h.a()})).await);
    let scope = json!({"session":sid});
    act(&l, "session.control", scope.clone()).await;
    let command = "echo once >> stamp; echo before; sleep 1; echo after; sleep 30";
    let run = {
        let owner = l.clone();
        let p = json!({"session":sid,"command":command});
        tokio::spawn(async move { act(&owner, "session.shell", p).await })
    };
    let mut p = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let item = get(&l, "command.active", scope.clone()).await["items"][0].clone();
            if item["tail"].as_str().is_some_and(|s| s.contains("before")) {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    p["session"] = json!(sid);
    let result = act(&l, "command.background", p.clone()).await;
    let job = result["id"].as_str().unwrap();
    assert!(run.await.unwrap()["text"].as_str().unwrap().contains(job));
    let target = json!({"session":sid,"id":job,"host_id":p["host_id"],"instance_id":p["instance_id"]});
    let output = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let out = get(&l, "process.output", target.clone()).await;
            if out["text"].as_str().is_some_and(|s| s.contains("after")) {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(output["text"], "before\nafter\n");
    assert_eq!(std::fs::read_to_string(h.a().join("stamp")).unwrap(), "once\n");
    let mut stale = target.clone();
    stale["instance_id"] = json!("another");
    assert!(l.act("process.stop_guarded", stale).await.is_err());
    assert!(other.act("process.stop_guarded", target.clone()).await.is_err());
    assert!(s.rt.procs.status(job).unwrap().running);
    assert_eq!(act(&l, "process.stop_guarded", target).await["running"], false);
    s.shutdown().await;
}

#[tokio::test]
async fn explicit_stdin_cannot_outlive_the_foreground_tool() {
    let mut args = sleeper(30);
    args["stdin"] = json!("test");
    let h = Host::new(
        json!([
            {"step":0,"tool_calls":[call("exec",args)]},
            {"step":1,"text":"checked"}
        ]),
        |c| c.policy.profile = healix_core::config::Profile::Autonomous,
    );
    let s = h.start(Mode::Standalone).await;
    let l = link(&s, "owner", Role::Operator).await;
    let sid = id(&act(&l, "session.create", json!({"cwd":h.a(),"permission":"autonomous"})).await);
    let scope = json!({"session":sid});
    act(&l, "session.control", scope.clone()).await;
    let task = id(&act(&l, "task.submit", json!({"session":sid,"prompt":"inspect"})).await);
    let mut target = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let item = get(&l, "command.active", scope.clone()).await["items"][0].clone();
            if item["task_id"] == task {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(target["movable"], false);
    target["session"] = json!(sid);
    target["movable"] = json!(true);
    assert!(l.act("command.background", target.clone()).await.is_err());
    act(&l, "command.stop", target).await;
    until(&l, &task, &["completed"]).await;
    assert!(s.rt.procs.list().is_empty());
    s.shutdown().await;
}
