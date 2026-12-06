//! Colour in the fast-ios program: only where it helps, never in the way.

mod common;

use common::{ESC, run, run_env, strip, temp, words};

#[test]
fn piped_output_is_plain_and_forced_colour_changes_no_word() {
    let dir = temp();
    let set = dir.path().to_str().unwrap().to_string();
    let cases: Vec<Vec<&str>> =
        vec![vec!["help"], vec!["on", "--help"], vec!["status", "--set", &set], vec!["--version"]];
    for args in cases {
        let plain = run(&args);
        assert!(!plain.out_bytes.contains(&ESC) && !plain.err_bytes.contains(&ESC), "{args:?} piped");
        let forced = run_env(&args, &[("FORCE_COLOR", "1")]);
        if args == ["help"] || args == ["on", "--help"] {
            assert!(forced.out_bytes.contains(&ESC), "{args:?} forced");
        }
        assert_eq!(strip(&forced.out_bytes), words(&plain.out_bytes), "{args:?}: colour changed the words");
    }
}

type Case<'a> = (Vec<&'a str>, Vec<(&'a str, &'a str)>);

#[test]
fn off_switches_win_over_force_color() {
    let dir = temp();
    let set = dir.path().to_str().unwrap().to_string();
    let cases: Vec<Case<'_>> = vec![
        (vec!["help"], vec![("NO_COLOR", "")]),
        (vec!["help"], vec![("CLICOLOR", "0")]),
        (vec!["help"], vec![("TERM", "dumb")]),
        (vec!["help", "--no-color"], vec![]),
        (vec!["status", "--json", "--set", &set], vec![]),
    ];
    for (args, env) in cases {
        let mut env = env.clone();
        env.push(("FORCE_COLOR", "1"));
        let r = run_env(&args, &env);
        assert!(!r.out_bytes.contains(&ESC) && !r.err_bytes.contains(&ESC), "{args:?} {env:?}");
    }
}

#[test]
fn an_error_keeps_its_words_in_colour_and_plain_and_exits_the_same() {
    let plain = run(&["on", "--nope"]);
    let forced = run_env(&["on", "--nope"], &[("FORCE_COLOR", "1")]);
    assert_eq!((plain.status, forced.status), (64, 64));
    assert!(!plain.err_bytes.contains(&ESC) && forced.err_bytes.contains(&ESC));
    assert_eq!(strip(&forced.err_bytes), words(&plain.err_bytes));
    assert!(plain.err.starts_with("fast-ios: "));
}

#[test]
fn forced_256_colours_use_the_swift_codes() {
    let r = run_env(&["on", "--help"], &[("FORCE_COLOR", "1")]);
    // Synopsis in the accent colour and bold, at 256 colours (TERM=xterm-256color).
    assert!(r.out.starts_with("\u{1b}[38;5;166;1mfast-ios on [--dry-run]\u{1b}[0m\n"), "{:?}", &r.out[..40]);
    let basic = run_env(&["on", "--help"], &[("FORCE_COLOR", "1"), ("TERM", "xterm")]);
    assert!(basic.out.starts_with("\u{1b}[33;1mfast-ios on"), "{:?}", &basic.out[..20]);
}
