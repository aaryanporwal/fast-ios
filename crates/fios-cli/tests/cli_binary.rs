//! The fast-ios program: option checks, exit codes, errors, and the
//! first-time fixes that live in the front end.

mod common;

use common::{TEST_LABEL, run, run_in, temp};

fn test_plist() -> std::path::PathBuf {
    fios_host::paths::launch_agents_dir().join(format!("{TEST_LABEL}.plist"))
}

#[test]
fn every_command_refuses_an_unknown_option_with_exit_64_before_anything_runs() {
    let commands = common::commands();
    assert!(commands.len() >= 20, "{commands:?}");
    for c in ["on", "off", "slim", "run", "pool", "template", "release"] {
        assert!(commands.iter().any(|x| x == c), "help does not list {c}");
    }
    for command in &commands {
        for bad in ["--definitely-not-an-option", "--dry-run=1"] {
            if bad == "--dry-run=1" && command == "version" {
                continue;
            }
            let dir = temp();
            let state = dir.path().join("state"); // must stay absent
            let set = dir.path().join("never-made"); // must stay absent
            let r = run_in(&[command, "--set", set.to_str().unwrap(), bad], &state, &[]);
            assert_eq!(r.status, 64, "{command} {bad}: exit {}, {}", r.status, r.err);
            assert!(r.err.contains("Nothing was changed"), "{command} {bad}: {}", r.err);
            assert!(r.elapsed.as_secs() < 5, "{command} {bad} took {:?}", r.elapsed);
            assert!(!state.exists(), "{command} {bad} wrote state");
            assert!(!set.exists(), "{command} {bad} created the --set folder");
            assert!(!test_plist().exists(), "{command} {bad} installed a helper");
        }
    }
    // JSON mode refuses the same way, as JSON.
    let r = run(&["on", "--json", "--definitely-not-an-option"]);
    assert_eq!(r.status, 64);
    assert!(r.out.contains("\"code\" : \"usage\""), "{}", r.out);
}

#[test]
fn equals_forms_work_and_a_flag_refuses_a_value() {
    let r = run(&["on", "--dry-run=1"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("unexpected value '1' for '--dry-run'"), "{}", r.err);
    let r = run(&["--nope"]);
    assert_eq!(r.status, 64);
    assert!(r.err.starts_with("error: unexpected argument '--nope' found"), "{}", r.err);
    assert!(r.err.contains("Nothing was changed. For more information, try '--help'."), "{}", r.err);
    // `--flag=value` is the same as `--flag value`.
    assert_eq!(run(&["completions", "--set=/nonexistent/../tmp", "zsh"]).status, 0);
}

#[test]
fn version_in_text_and_json() {
    let r = run(&["--version"]);
    assert_eq!((r.status, r.out.as_str()), (0, format!("fast-ios {}\n", fios_cli::VERSION).as_str()));
    assert_eq!(run(&["version"]).out, r.out);
    let j = run(&["--version", "--json"]);
    assert_eq!(j.out, format!("{{\n  \"schemaVersion\" : 1,\n  \"version\" : \"{}\"\n}}\n", fios_cli::VERSION));
}

#[test]
fn mistakes_get_a_did_you_mean_tip() {
    let r = run(&["sl"]);
    assert_eq!(r.status, 64);
    assert!(
        r.err.starts_with("error: unrecognized subcommand 'sl'\n\n  tip: a similar subcommand exists: 'slim'"),
        "{}",
        r.err
    );
    let r = run(&["staus"]);
    assert!(r.err.contains("tip: a similar subcommand exists: 'status'"), "{}", r.err);
    let r = run(&["on", "--dryrun"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("tip: a similar argument exists: '--dry-run'"), "{}", r.err);
    let r = run(&["lane", "strat"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("tip: a similar value exists: 'start'"), "{}", r.err);
    let r = run(&["updte", "--json"]);
    assert_eq!(r.status, 64);
    let j: serde_json::Value = serde_json::from_str(&r.out).unwrap();
    assert_eq!(j["error"]["code"], "usage");
    assert_eq!(
        j["error"]["message"],
        "unrecognized subcommand 'updte' tip: a similar subcommand exists: 'update' Nothing was changed."
    );
}

#[test]
fn completions_for_every_shell() {
    for (shell, marker) in [("zsh", "#compdef fast-ios"), ("fish", "complete -c fast-ios"), ("bash", "_fast__ios()")] {
        let r = run(&["completions", shell]);
        assert_eq!(r.status, 0, "{shell}: {}", r.err);
        assert!(r.out.contains(marker), "{shell}: no {marker}");
        assert!(r.out.contains("lane") && r.out.contains("dry-run"), "{shell}: commands or options missing");
        assert!(r.out.ends_with('\n'));
    }
    let r = run(&["completions"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("<shell>"), "{}", r.err);
    let r = run(&["completions", "tcsh"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("[possible values: zsh, fish, bash]"), "{}", r.err);
}

#[test]
fn a_missing_engine_step_fails_cleanly_never_a_panic() {
    // Wave 2 fills these in; until then each says what is missing, exit 1.
    for args in [vec!["status"], vec!["doctor"], vec!["catalog"], vec!["leases"]] {
        let r = run(&args);
        assert!(r.status == 1 || r.status == 0, "{args:?}: {}", r.err);
        assert!(!r.err.contains("panicked"), "{args:?}: {}", r.err);
    }
}

#[test]
fn set_creates_its_folder_and_refuses_a_file() {
    let dir = temp();
    let set = dir.path().join("sims");
    let r = run(&["completions", "zsh", "--set", set.to_str().unwrap()]);
    assert_eq!(r.status, 0);
    assert!(set.is_dir());
    let file = dir.path().join("file");
    std::fs::write(&file, b"x").unwrap();
    let r = run(&["completions", "zsh", "--set", file.to_str().unwrap()]);
    assert_eq!(r.status, 1);
    assert!(r.err.contains("is a file, not a folder"), "{}", r.err);
}

#[test]
fn uninstall_refuses_json() {
    let r = run(&["uninstall", "--json"]);
    assert_eq!(r.status, 64);
    assert!(r.out.contains("uninstall has no --json output"));
}

#[test]
fn dry_run_refuses_a_simulator() {
    let r = run(&["off", "booted", "--dry-run"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("--dry-run works with `fast-ios on` and `fast-ios off` alone"), "{}", r.err);
    // `on` takes no simulator at all.
    let r = run(&["on", "booted", "--dry-run"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("unexpected argument 'booted'"), "{}", r.err);
}

// MARK: - First-time customer fixes in the program

#[test]
fn help_and_errors_say_light_and_full_never_slim_or_stock() {
    let mut texts = vec![run(&["help"]).out, run(&["help", "--json"]).out];
    for c in common::commands().iter().filter(|c| *c != "version") {
        texts.push(run(&[c, "--help"]).out);
    }
    for t in texts {
        // Allowed: the command's own name (in `fast-ios slim`, the help list
        // and the MCP tool list) and the other tool's name, simslim.
        let words: String = t
            .split('\n')
            .filter(|l| !l.starts_with("  slim "))
            .collect::<Vec<_>>()
            .join("\n")
            .replace("fast-ios slim", "")
            .replace("simslim", "")
            .replace("\"slim\"", "")
            .replace(", slim,", "");
        for bad in [" slim", "Slim", "slimm", "stock", "Stock"] {
            assert!(!words.contains(bad), "help text says \"{bad}\": {}", &t[..t.len().min(300)]);
        }
    }
}

#[test]
fn status_help_lists_verbose() {
    assert!(run(&["status", "--help"]).out.contains("--verbose"));
}

#[test]
fn release_without_a_udid_says_what_to_do() {
    let r = run(&["release"]);
    assert_eq!(r.status, 64, "{}", r.err);
    assert!(r.err.contains("release needs the UDID") && !r.err.contains("arguments."), "{}", r.err);
}

#[test]
fn shot_json_without_app_names_the_option() {
    let r = run(&["shot", "--json"]);
    assert_eq!(r.status, 64);
    assert!(r.out.contains("needs --app") && !r.out.contains("arguments.app"), "{}", r.out);
}

#[test]
fn heal_without_an_app_names_a_bundle_id() {
    let r = run(&["heal", "booted", "--app"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("bundle id"), "{}", r.err);
    let r = run(&["heal"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("heal needs a simulator"), "{}", r.err);
}

#[test]
fn flags_that_need_a_value_say_so() {
    let r = run(&["run", "--ttl"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("a value is required for '--ttl <duration>'"), "{}", r.err);
    let r = run(&["run", "--ttl", "soon"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("--ttl needs a duration such as 90s, 30m or 2h; got soon."), "{}", r.err);
    let r = run(&["pool", "--size", "x"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("--size needs a whole number"), "{}", r.err);
    let r = run(&["bench", "--scenario", "nope"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("--scenario takes boot, app, all, parallel, shot or build; got nope."));
    let r = run(&["shot", "--app", "A.app", "extra"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("unexpected argument 'extra'"), "{}", r.err);
}

#[test]
#[ignore = "needs the release tool (fios-mcp wiring)"]
fn release_of_a_simulator_that_is_not_leased() {
    let r = run(&["release", "ABC"]);
    assert_eq!(r.status, 1);
    assert!(r.err.contains("ABC is not leased"), "{}", r.err);
}

#[test]
fn unknown_keep_lists_the_categories() {
    let r = run(&["profile", "/nonexistent.app", "--keep", "widgetz"]);
    assert_eq!(r.status, 64);
    assert!(r.err.contains("--keep does not know \"widgetz\"") && r.err.contains("widgets"), "{}", r.err);
}

#[test]
fn on_dry_run_from_path_finds_its_own_program() {
    let dir = temp();
    let r = run_in(&["on", "--dry-run", "--set", dir.path().to_str().unwrap()], &dir.path().join("state"), &[]);
    assert_eq!(r.status, 0, "{}{}", r.out, r.err);
    assert!(r.out.contains("Dry run: nothing was changed"));
    assert!(!test_plist().exists());
}

#[test]
fn uninstall_dry_run_lists_and_changes_nothing() {
    let dir = temp();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let r = run_in(&["uninstall", "--dry-run", "--set", dir.path().to_str().unwrap()], &state, &[]);
    assert_eq!(r.status, 0, "{}{}", r.out, r.err);
    assert!(r.out.contains("Dry run: nothing was changed") && r.out.contains(state.to_str().unwrap()));
    assert!(state.exists());
}

#[test]
#[ignore = "needs the lease tool (fios-mcp wiring)"]
fn lease_and_run_stop_within_seconds_when_memory_is_short() {
    let dir = temp();
    let env = [("FASTIOS_RESERVE_MB", "99999999")];
    let lease =
        run_in(&["lease", "--full", "--set", dir.path().to_str().unwrap(), "--json"], &dir.path().join("s1"), &env);
    if lease.status == 1 && lease.out.contains("No available iOS runtime") {
        return;
    }
    assert_eq!(lease.status, 2, "{}{}", lease.out, lease.err);
    assert!(lease.out.contains("\"reason\" : \"memory\""));
    assert!(lease.out.contains("\"message\" : \"No simulator was started: "));
    assert!(lease.out.contains("--wait-for-memory 5m"));
}

#[test]
fn aliases_run_their_command() {
    let r = run(&["upgrade", "--help"]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(r.out, run(&["update", "--help"]).out);
    assert_eq!(run(&["help", "upgrade"]).out, r.out);
    assert_eq!(run(&["screenshot", "--help"]).out, run(&["shot", "--help"]).out);
}
