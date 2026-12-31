//! Only local scripted sessions and a virtual terminal.
mod common;
use common::*;

#[test]
fn appearance_defaults_follow_the_locale_and_explicit_language_wins() {
    for (extra, label) in [("", "무엇을 할까요?"), ("[language]\ninterface='en'", "Ask for something")] {
        let e = Env::with(extra);
        let t = Tui::spawn_with(&e.home(), &e.work(), &[], 80, 24, |c| {
            c.env("LC_ALL", "ko_KR.UTF-8");
        });
        t.wait(label);
    }
}

#[cfg(unix)]
#[test]
fn appearance_titles_use_state_and_workspace_leaf_and_restore_on_disable() {
    let e = Env::new();
    let t = e.tui(&[]);
    t.wait("Ask for something");
    assert!(t.has_written("\x1b[22;0t"));
    assert!(t.has_written("\x1b]2;HEALIX · idle · 작업 dir\x1b\\"));
    t.line("메모 private");
    t.wait("Approve?");
    assert!(t.has_written("\x1b]2;HEALIX · Waiting for approval · 작업 dir\x1b\\"));
    t.send("\x03");
    t.wait("cancelled by");
    t.line("/title off");
    t.wait("Terminal title off");
    assert!(t.has_written("\x1b[23;0t"));
    assert!(!t.has_written("\x1b[?1004h"));
}

#[test]
fn appearance_chat_marks_answers_and_honors_ascii() {
    for (extra, prompt, answer) in
        [("", "› hello", "● Hello!"), ("[ui]\nascii=true\ntheme='mono'\nreduce_motion=true", "> hello", "* Hello!")]
    {
        let e = Env::with(extra);
        let t = e.tui(&[]);
        t.wait("Ask for something");
        t.line("hello");
        let s = t.wait("I heard you.");
        assert!(s.contains(prompt) && s.contains(answer), "{s}");
        if !extra.is_empty() {
            assert!(!t.has_written("\x1b[36m"));
        }
    }
}

#[cfg(unix)]
#[test]
fn appearance_an_edit_leaves_the_footer_in_place() {
    let e = Env::new();
    let t = e.tui(&[]);
    t.wait("? keys");
    t.send("l");
    t.wait("› l");
    let before = t.written_count("asks before changes");
    t.send("etters");
    t.wait("› letters");
    assert_eq!(t.written_count("asks before changes"), before);
    t.send("\x0c");
    t.wait_until("full redraw", |_| t.written_count("asks before changes") > before);
}

#[cfg(unix)]
#[test]
fn appearance_focus_bell_needs_a_report_and_a_new_approval() {
    let e = Env::with("[ui]\nnotify_unfocused=true");
    let t = e.tui(&[]);
    t.wait("Ask for something");
    assert!(t.has_written("\x1b[?1004h"));
    t.line("hello");
    t.wait("I heard you.");
    t.wait_until("idle", |s| !s.contains("Esc interrupts"));
    assert_eq!(t.written_count("\x07"), 0);
    t.send("\x1b[O");
    t.line("메모");
    t.wait("Approve?");
    t.send("\x0c");
    t.wait_until("redrawn", |_| t.written_count("Approve?") > 1);
    assert_eq!(t.written_count("\x07"), 1);
}

#[test]
fn appearance_twelve_column_input_preserves_wide_letters_on_resize() {
    let e = Env::new();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 12, 12);
    t.wait("› ");
    t.send("가나다라마바");
    t.wait("마바");
    t.resize(80, 24);
    t.wait("› 가나다라마바");
    t.send("\x15");
    t.line("/theme mono");
    t.wait("Terminal theme · mono");
    assert_eq!(e.json(&["config", "show"])["healix"]["ui"]["theme"], "mono");
}

#[cfg(unix)]
#[test]
fn appearance_no_color_and_dumb_terminals_suppress_decoration() {
    let e = Env::with("[ui]\ntheme='dark'\nnotify_unfocused=true");
    let t = Tui::spawn_with(&e.home(), &e.work(), &[], 80, 24, |c| {
        c.env("TERM", "dumb");
        c.env("NO_COLOR", "1");
    });
    t.wait("Ask for something");
    for code in ["\x1b]2;", "\x1b[22;0t", "\x1b[?1004h", "\x1b[96m", "\x1b[1m"] {
        assert!(!t.has_written(code), "{code:?}");
    }
}

#[test]
fn appearance_palettes_use_only_reported_backgrounds() {
    use healix_core::config::Theme;
    assert_eq!(Theme::Auto.resolved("15;0"), Theme::Dark);
    assert_eq!(Theme::Auto.resolved("0;15"), Theme::Light);
    assert_eq!(Theme::Auto.resolved("unknown"), Theme::Auto);
    assert_eq!(Theme::Mono.resolved("15;0"), Theme::Mono);
    assert_eq!(Theme::Dark.resolved("0;15"), Theme::Dark);
}

#[test]
fn denial_choices_never_approve_and_keep_the_draft() {
    for key in ["r", "s"] {
        let e = Env::new();
        let t = e.tui(&[]);
        t.wait("Ask for something");
        t.line("메모");
        let screen = t.wait("Approve?");
        assert!(screen.contains("Deny and stop") && screen.contains("Deny with a reason"), "{screen}");
        t.send("\x1b[200~untouched draft\x1b[201~");
        t.answer(key);
        if key == "r" {
            t.wait("Reason for denial");
            t.line("keep this file unchanged");
            t.wait("keep this file unchanged");
            t.wait("DENIED by the operator");
        } else {
            t.wait("cancelled by");
        }
        t.wait("› untouched draft");
        assert!(!e.work().join("메모.txt").exists());
    }
}

#[test]
fn approval_keeps_the_action_risk_and_selected_choice_on_a_small_screen() {
    let e = Env::new();
    let t = Tui::spawn(&e.home(), &e.work(), &[], 40, 12);
    t.wait("Ask for something");
    t.line("메모");
    // ConPTY can deliver the prompt and the final shortcut row separately.
    let s = t.wait_until("approval and its footer", |s| s.contains("Approve?") && s.contains("Ctrl+O"));
    for part in ["메모.txt", "R2", "Yes", "Ctrl+O"] {
        assert!(s.contains(part), "{part}: {s}");
    }
    // The preceding option wraps to several lines on a narrow display.
    t.send("\x1b[A\x1b[A");
    let s = t.wait("Deny and stop");
    assert!(s.contains("메모.txt") && s.contains("R2"), "{s}");
    t.answer("");
    t.wait("cancelled by");
    assert!(!e.work().join("메모.txt").exists());
}

#[test]
fn clarity_session_help_and_effort() {
    let e = Env::new();
    let t = e.tui(&[]);
    t.wait("asks before changes");
    t.line("/help").wait("/help all");
    let details = t.line("/help permissions").wait("/permissions [LEVEL]");
    assert!(details.contains("Search results") && details.contains("/permissions"), "{details}");
    t.line("/effort high").wait("Effort: high");
    let s = t.line("/status").wait("/status daemon · /context · /usage");
    assert!(s.contains("mock/mock") && s.contains("high") && s.contains("asks before changes"), "{s}");
}

#[test]
fn clarity_shortcut_keeps_an_unsent_draft() {
    let e = Env::with("[ui.shortcuts]\nF6='status'");
    e.daemon();
    let t = e.tui(&[]);
    t.wait("asks before changes");
    t.send("unsent draft").wait("unsent draft");
    let screen = t.send("\x1b[17~").wait("/status daemon · /context · /usage");
    assert!(screen.contains("› unsent draft"), "{screen}");
    assert!(e.json(&["task", "list"]).as_array().unwrap().is_empty());
}

#[test]
fn clarity_auto_replaces_the_footer_until_revoked() {
    let e = Env::new();
    let t = e.tui(&[]);
    t.wait("asks before changes");
    t.send("\x1b[Z").wait("accepts edits");
    let screen = t.send("\x1b[Z").wait("auto-approval (Shift+Tab) · files, next task · Uses 0");
    assert!(!screen.contains("accepts edits (Shift+Tab)"), "{screen}");
    t.send("\x1b[Z").wait("planning (Shift+Tab)");
}

#[test]
fn clarity_rejects_keys_that_could_authorize_an_action() {
    for (key, action) in [("F6", "approve"), ("Enter", "status"), ("F01", "help")] {
        let cfg = healix_core::Config::convert_toml(
            &format!("[ui.shortcuts]\n{key}='{action}'"),
            std::path::Path::new("config.toml"),
        );
        if let Ok(value) = cfg {
            let c: healix_core::Config = serde_json::from_value(value["healix"].clone()).unwrap();
            assert!(!c.validate().is_empty(), "{key} {action}");
        }
    }
}
