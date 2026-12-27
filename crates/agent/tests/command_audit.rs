//! Evaluate literal argv, never run these programs.
use healix_agent::{
    command::Classifier,
    policy::{Assessment, Decision, PolicyEngine},
};
use healix_core::{Config, Paths, config::Profile};
use healix_storage::Db;

#[test]
fn development_commands_match_the_audit() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(&dir.path().join("home"));
    paths.ensure().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    let policy = PolicyEngine::new(&Config::default(), &paths, Db::open(&paths.database()).unwrap()).unwrap();
    let classifier = Classifier { rules: &[], restricted_network: false };
    let mut seen = std::collections::HashSet::new();
    let mut wrong = vec![];
    for line in include_str!("../../../docs/development/command-audit.md").lines().filter(|s| s.starts_with("| ")) {
        let cols = line.split('|').map(str::trim).collect::<Vec<_>>();
        let cmd = cols[1];
        assert!(seen.insert(cmd));
        let words: Vec<String> = cmd.split_whitespace().map(String::from).collect();
        let (risk, reason) = classifier.argv(&words[0], &words[1..]);
        let mut a = Assessment::new(risk, cmd).because(&reason);
        a.commands.push((risk, words));
        a.analyzed = true;
        let result = match policy.decide("exec", &a, Profile::Supervised, &ws) {
            Decision::Allow => "allow",
            Decision::Ask { .. } => "ask",
            Decision::Deny { .. } => "deny",
        };

        if result != cols[3] {
            wrong.push(cmd);
        }
    }
    assert!(seen.len() >= 150);
    assert!(wrong.is_empty(), "{wrong:?}");
}
