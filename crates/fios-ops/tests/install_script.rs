//! packaging/install.sh, run the way the menu bar app's Update button runs
//! it: as a child of the app it has to quit. Up to 1.2.0 the script used
//! `pkill`, which on macOS skips the programs that started it, so the app
//! was replaced on disk but kept running, and its button did nothing.
//!
//! The app is a stand-in shell with the app's path as its name; the macOS
//! tools that need a real bundle or a screen are small fakes on PATH.
//! `cargo xtask smoke` does the same with the real app.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/install.sh")
}

fn tool(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(40), "waited 40s for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A temp folder with the fakes, the old app in `Apps/` and a "download".
fn setup() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    for d in ["bin", "home", "links", "Apps/fast-ios.app/Contents/MacOS", "new/fast-ios.app/Contents/MacOS"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    fs::write(root.join("Apps/fast-ios.app/version"), "old").unwrap();
    fs::write(root.join("new/fast-ios.app/version"), "new").unwrap();
    tool(&root.join("new/fast-ios.app/Contents/MacOS"), "fast-ios", "echo fast-ios 9.9.9");
    fs::write(root.join("app.zip"), "").unwrap();
    let bin = root.join("bin");
    tool(&bin, "uname", "echo Darwin");
    tool(&bin, "sw_vers", "echo 15.0");
    tool(&bin, "codesign", "exit 0");
    // `ditto -x -k zip dir` unpacks the "download"; `ditto a b` copies.
    tool(&bin, "ditto", r#"if [ "$1" = -x ]; then cp -R "$ROOT/new/fast-ios.app" "$4/"; else cp -R "$1" "$2"; fi"#);
    // Like macOS: with a copy already running, opens nothing new.
    tool(
        &bin,
        "open",
        r#"echo open >> "$ROOT/opened"
old=$(cat "$ROOT/old.pid" 2>/dev/null)
if [ -n "$old" ] && kill -0 "$old" 2>/dev/null; then exit 0; fi
bash -c 'exec -a "$0" sleep 60' "$1/Contents/MacOS/FastIOSBar" >/dev/null 2>&1 &
echo $! > "$ROOT/new.pid""#,
    );
    t
}

/// The environment `fast-ios update` gives the script, plus the fakes.
fn command(root: &Path, program: &str) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", root.join("bin").display()))
        .env("ROOT", root)
        .env("HOME", root.join("home"))
        .env("SCRIPT", script())
        .env("APP", root.join("Apps/fast-ios.app/Contents/MacOS/FastIOSBar"))
        .env("FASTIOS_NO_ANALYTICS", "1")
        .env("FASTIOS_ZIP_URL", format!("file://{}", root.join("app.zip").display()))
        .env("FASTIOS_APP_DIR", root.join("Apps"))
        .env("FASTIOS_BIN_DIR", root.join("links"))
        .stdin(Stdio::null());
    c
}

#[test]
fn an_update_from_the_app_itself_replaces_the_running_app() {
    let t = setup();
    let root = t.path();
    // The app starts the script and waits for it, as the Update button does.
    // It writes down when it outlives the script.
    let mut app = command(root, "/bin/bash")
        .args(["-c", r#"exec -a "$APP" /bin/bash -c "$BODY""#])
        .env(
            "BODY",
            r#"echo $$ > "$ROOT/old.pid"; bash "$SCRIPT" > "$ROOT/log" 2>&1; echo "$?" > "$ROOT/survived"; sleep 60"#,
        )
        .process_group_of_its_own()
        .spawn()
        .unwrap();
    wait_for("the old app to quit", || {
        assert!(!root.join("survived").exists(), "the old app outlived the update:\n{}", read(&root.join("log")));
        app.try_wait().unwrap().is_some()
    });
    wait_for("the script to end", || read(&root.join("log")).contains("fast-ios: done."));
    assert_eq!(read(&root.join("Apps/fast-ios.app/version")), "new");
    let new = read(&root.join("new.pid"));
    assert!(!new.is_empty(), "the new app was opened:\n{}", read(&root.join("log")));
    let _ = Command::new("kill").arg(new).status();
}

/// A copy in another folder, or a program that only mentions the path,
/// is not the app being replaced.
#[test]
fn an_update_leaves_other_programs_alone() {
    let t = setup();
    let root = t.path();
    let app = root.join("Apps/fast-ios.app/Contents/MacOS/FastIOSBar");
    let named =
        |name: String| command(root, "/bin/bash").args(["-c", r#"exec -a "$0" sleep 60"#]).arg(name).spawn().unwrap();
    let mut others = [
        named(format!("/elsewhere{}", app.display())),
        named(format!("{}-helper", app.display())),
        named(format!("tail -f {}", app.display())),
    ];
    let out = command(root, "/bin/bash").arg(script()).env("FASTIOS_OPEN", "0").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!root.join("opened").exists(), "FASTIOS_OPEN=0 opens nothing");
    for o in &mut others {
        assert!(o.try_wait().unwrap().is_none(), "another program was quit");
        let _ = o.kill();
        let _ = o.wait();
    }
}

trait Group {
    fn process_group_of_its_own(&mut self) -> &mut Self;
}

impl Group for Command {
    fn process_group_of_its_own(&mut self) -> &mut Self {
        std::os::unix::process::CommandExt::process_group(self, 0)
    }
}
