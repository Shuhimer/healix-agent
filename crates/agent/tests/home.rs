//! Alone in its process, because it says where the home directory is.
use healix_agent::*;
use healix_core::{Config, Paths};
use healix_storage::Db;

#[test]
fn a_repository_in_the_home_directory_is_not_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("me");
    // Nothing else runs here yet.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("USERPROFILE", &home);
        std::env::set_var("CLAUDE_CONFIG_DIR", home.join("personal"));
    }
    let write = |p: &str, t: &str| {
        std::fs::create_dir_all(home.join(p).parent().unwrap()).unwrap();
        std::fs::write(home.join(p), t).unwrap();
    };
    write(".git/HEAD", "");
    write(".claude/rules/default.md", "DEFAULT RULE");
    write("personal/rules/sub/one.md", "CUSTOM RULE");
    write("personal/rules/two.md", "---\npaths: '*.rs'\n---\nLATER RULE");
    write("AGENTS.md", "HOME @notes.md");
    write("notes.md", "NOTES");
    write("got/AGENTS.md", "GOT @~/notes.md @here.md");
    write("got/here.md", "HERE");
    let paths = Paths::under(&dir.path().join("own"));
    paths.ensure().unwrap();
    let text = "[model]\nprovider='mock'\nname='m'\n[providers.mock]\nkind='mock'\nscript='none'\n";
    let c = Config::parse_toml(text, &dir.path().join("c.toml")).unwrap();
    let rt = Runtime::new(c, paths.clone(), Db::open(&paths.database()).unwrap()).unwrap();
    let t = instructions::project(&rt, &home.join("got")).0;
    assert!(t.contains("GOT") && t.contains("HERE") && !t.contains("NOTES") && !t.contains("HOME"), "{t}");
    // In the home directory itself its file counts, and one of something that
    // was put there still reaches no further than its own directory.
    let t = instructions::project(&rt, &home).0;
    assert!(t.contains("HOME") && t.contains("NOTES"), "{t}");
    let t = instructions::directory(&rt, &home, "got").0;
    assert!(t.contains("GOT") && !t.contains("NOTES"), "{t}");
    let t = instructions::person(&rt, &home.join("got")).0;
    assert!(t.contains("CUSTOM RULE") && !t.contains("DEFAULT RULE") && !t.contains("LATER RULE"), "{t}");
}
