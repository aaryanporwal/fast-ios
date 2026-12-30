//! The second half of `cargo xtask smoke`: a real update.
//!
//! Up to 1.2.0 the Update button installed the new version and left the old
//! app running, and no test noticed, because none updated a running app from
//! its own button. This one does, with the zip that is about to ship: a copy
//! of the app that says it is version 0.0.1 opens its panel, clicks Update
//! and Sparkle's buttons, and must be gone afterwards, with the new version
//! running in its place. The signature is checked on the way, with the
//! public key in the app, so a wrong key fails here too.

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::smoke::{App, Home, tail};
use crate::util::{self, Result, fail};
use crate::{bundle, sparkle};

const UPDATE_LIMIT: Duration = Duration::from_secs(180);
const REOPEN_LIMIT: Duration = Duration::from_secs(30);

pub fn run(home: &Home) -> Result {
    println!("smoke: an older copy updates itself with its Update button");
    let io = |e: std::io::Error| fail(format!("smoke: {e}"));
    let version = util::workspace_version()?;
    let new_build = plist_value(&bundle::app_path(), "CFBundleVersion")?;

    let server = TcpListener::bind("127.0.0.1:0").map_err(io)?;
    let base = format!("http://{}", server.local_addr().map_err(io)?);
    let feed = sparkle::appcast(&format!("{base}/app.zip"))?;
    let zip = fs::read(bundle::zip_path(&version)).map_err(io)?;
    thread::spawn(move || {
        for stream in server.incoming().flatten() {
            let _ = serve(stream, feed.as_bytes(), &zip);
        }
    });

    // The path the system reports for the running app, without /var's link.
    let folder = home.0.canonicalize().map_err(io)?.join("Applications");
    bundle::mkdirs(&folder)?;
    let app = folder.join(bundle::APP_NAME);
    util::run(util::cmd("ditto").arg(bundle::app_path()).arg(&app))?;
    let set = |key: &str, kind: &str, value: &str| {
        util::run(util::cmd("plutil").args(["-replace", key, kind, value]).arg(app.join("Contents/Info.plist")))
    };
    set("CFBundleVersion", "-string", "1")?;
    set("CFBundleShortVersionString", "-string", "0.0.1")?;
    set("SUFeedURL", "-string", &format!("{base}/appcast.xml"))?;
    set("NSAppTransportSecurity", "-json", r#"{"NSAllowsArbitraryLoads":true}"#)?;
    bundle::sign(&app, "-")?;

    let bin = app.join("Contents/MacOS/FastIOSBar");
    let mut old = App::start(&bin, &["--self-test-update"], &home.0)?;
    let old_pid = old.id();
    let status = old.wait(UPDATE_LIMIT)?;
    let lines = old.output();
    if let Some(why) = lines.iter().find_map(|l| l.strip_prefix("fastiosbar self-test failed: ")) {
        return Err(fail(format!("the update failed: {why}\n{}", tail(&lines))));
    }
    if status.is_none() {
        return Err(fail(format!("the old app still runs after the update\n{}", tail(&lines))));
    }

    let start = Instant::now();
    let new_pid = loop {
        if let Some(pid) = running(&bin)?.into_iter().find(|p| *p != old_pid) {
            break pid;
        }
        if start.elapsed() > REOPEN_LIMIT {
            return Err(fail(format!("the updated app did not open\n{}", tail(&lines))));
        }
        thread::sleep(Duration::from_millis(200));
    };
    let _ = util::cmd("kill").arg(new_pid.to_string()).status();
    let build = plist_value(&app, "CFBundleVersion")?;
    if build != new_build {
        return Err(fail(format!("the app is build {build} after the update, not {new_build}")));
    }
    Ok(())
}

fn plist_value(app: &Path, key: &str) -> Result<String> {
    util::output(util::cmd("plutil").args(["-extract", key, "raw", "-o", "-"]).arg(app.join("Contents/Info.plist")))
}

/// Processes started from `bin`.
fn running(bin: &Path) -> Result<Vec<u32>> {
    let list = util::output(util::cmd("ps").args(["-axww", "-o", "pid=", "-o", "command="]))?;
    Ok(pids_of(&list, &bin.to_string_lossy()))
}

fn pids_of(ps: &str, bin: &str) -> Vec<u32> {
    ps.lines()
        .filter_map(|l| {
            let (pid, command) = l.trim_start().split_once(' ')?;
            let rest = command.trim_start().strip_prefix(bin)?;
            if rest.is_empty() || rest.starts_with(' ') { pid.parse().ok() } else { None }
        })
        .collect()
}

/// Answers one request: the feed, or the zip.
fn serve(mut stream: TcpStream, feed: &[u8], zip: &[u8]) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut header = String::new();
    while reader.read_line(&mut header)? > 2 {
        header.clear();
    }
    let path = request.split(' ').nth(1).unwrap_or("");
    let body = if path.starts_with("/app.zip") { zip } else { feed };
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    if !request.starts_with("HEAD") {
        stream.write_all(body)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_app_by_its_path() {
        let ps = "  12 /t/A.app/FastIOSBar\n 345 /t/A.app/FastIOSBar --x\n   6 /t/A.app/FastIOSBarX\n7 tail /t/A.app/FastIOSBar\n";
        assert_eq!(pids_of(ps, "/t/A.app/FastIOSBar"), [12, 345]);
    }

    #[test]
    fn serves_the_feed_and_the_zip() {
        use std::io::Read as _;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = server.local_addr().unwrap();
        thread::spawn(move || {
            for s in server.incoming().flatten() {
                serve(s, b"feed", b"zip").unwrap();
            }
        });
        for (path, want) in [("/appcast.xml", "feed"), ("/app.zip", "zip")] {
            let mut s = TcpStream::connect(at).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut answer = String::new();
            s.read_to_string(&mut answer).unwrap();
            assert!(answer.ends_with(&format!("\r\n\r\n{want}")), "{answer}");
        }
    }
}
