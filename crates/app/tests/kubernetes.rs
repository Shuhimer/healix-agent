//! Remote work in a real cluster, with the manifests of `examples/kubernetes`.
//!
//! Needs `kubectl`, a disposable cluster named by `HEALIX_TEST_KUBECONFIG` and
//! an image in it named by `HEALIX_TEST_IMAGE`; see `cargo xtask test-remote`.
#![cfg(unix)]
mod common;
use common::*;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

struct Cluster {
    config: String,
    ns: String,
    dir: tempfile::TempDir,
}

impl Cluster {
    fn new() -> Self {
        let config =
            std::env::var("HEALIX_TEST_KUBECONFIG").expect("HEALIX_TEST_KUBECONFIG names a disposable cluster");
        let c = Self { config, ns: format!("healix-test-{}", std::process::id()), dir: tempfile::tempdir().unwrap() };
        c.ctl(&["create", "namespace", &c.ns], "");
        c
    }
    fn ctl(&self, args: &[&str], input: &str) -> String {
        let mut p = Command::new("kubectl")
            .args(["--kubeconfig", &self.config, "--namespace", &self.ns])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("kubectl");
        p.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = p.wait_with_output().unwrap();
        assert!(o.status.success(), "kubectl {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    }
    fn uid(&self) -> String {
        self.ctl(&["get", "pod", "healix-0", "-o", "jsonpath={.metadata.uid}"], "")
    }
}
impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = Command::new("kubectl")
            .args(["--kubeconfig", &self.config, "delete", "namespace", &self.ns, "--wait=false"])
            .output();
    }
}

#[test]
#[ignore = "needs a disposable Kubernetes cluster; run `cargo xtask test-remote --kubernetes`"]
fn remote_work_in_a_pod() {
    let k = Cluster::new();
    let image = std::env::var("HEALIX_TEST_IMAGE").expect("HEALIX_TEST_IMAGE names an image the cluster has");
    let mock = json!({"kind": "mock", "models": ["mock"], "script": "/data/config/script.json"});
    let cfg = json!({"model": "mock/mock", "healix": {"providers": {"mock": mock}}}).to_string();
    let map = json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "healix-config"}, "data": {"settings.json": cfg, "script.json": SCRIPT}});
    k.ctl(&["apply", "-f", "-"], &map.to_string());
    let all = include_str!("../../../examples/kubernetes/statefulset.yaml");
    let (_, set) = all.split_once("\n---\n").unwrap();
    k.ctl(&["apply", "-f", "-"], &set.replace("healix:latest", &image));
    k.ctl(&["rollout", "status", "statefulset/healix", "--timeout=180s"], "");

    // Only the rights that the example grants to people.
    k.ctl(&["apply", "-f", "-"], include_str!("../../../examples/kubernetes/access-role.yaml"));
    k.ctl(&["create", "serviceaccount", "person"], "");
    let who = format!("{}:person", k.ns);
    k.ctl(&["create", "rolebinding", "person", "--role=healix-attach", "--serviceaccount", &who], "");
    let token = k.ctl(&["create", "token", "person"], "");
    let mut c: Value =
        serde_json::from_str(&k.ctl(&["config", "view", "--raw", "--minify", "-o", "json"], "")).unwrap();
    c["users"][0]["user"] = json!({"token": token.trim()});
    let person = k.dir.path().join("person.json");
    std::fs::write(&person, c.to_string()).unwrap();
    let person = person.to_str().unwrap();

    let e = Env::new();
    e.ok(&[
        "remote",
        "add",
        "pod",
        "--pod",
        "healix-0",
        "--namespace",
        &k.ns,
        "--kubeconfig",
        person,
        "--environment",
        "staging",
    ]);
    assert_eq!(e.json(&["remote", "test", "pod"])["ok"], true);
    e.ok(&["-r", "pod", "session", "create", "job", "--cwd", "/workspace"]);
    let t = e.json(&["-r", "pod", "run", "--session", "job", "--background", "slow work"]);
    let id = t["id"].as_str().unwrap();
    let mut a = e.tui(&["attach", "-r", "pod", "job"]);
    a.wait("pod/job");
    a.wait("Working on it.");

    // The pod is replaced in the middle of the work.
    let old = k.uid();
    k.ctl(&["delete", "pod", "healix-0"], "");
    k.ctl(&["rollout", "status", "statefulset/healix", "--timeout=180s"], "");
    assert_ne!(k.uid(), old);
    let done = wait("the task continues in the new pod", || {
        let o = e.run(&["--json", "-r", "pod", "task", "show", id]);
        serde_json::from_slice::<Value>(&o.stdout).ok().filter(|t| t["state"] == "completed")
    });
    assert_eq!(done["result"], "## Slow work is done");
    let s = a.wait("Slow work is done");
    assert!(s.contains("replaced"), "the change of the pod is announced:\n{s}");
    assert_eq!(s.matches("› slow work").count(), 1, "{s}");
    assert_eq!(e.json(&["-r", "pod", "task", "list"]).as_array().unwrap().len(), 1);
    a.send("\x02d");
    assert_eq!(a.exit_code(), 0);

    // Two pods match: refuse to choose.
    e.ok(&["remote", "add", "any", "--selector", "app=healix", "--namespace", &k.ns, "--kubeconfig", person]);
    assert_eq!(e.json(&["remote", "test", "any"])["ok"], true);
    k.ctl(&["scale", "statefulset/healix", "--replicas=2"], "");
    k.ctl(&["rollout", "status", "statefulset/healix", "--timeout=180s"], "");
    let o = e.run(&["remote", "test", "any"]);
    let m = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(!o.status.success() && m.contains("several pods"), "{m}");
}
