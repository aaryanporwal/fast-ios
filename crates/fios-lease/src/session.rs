//! A readable name for whoever takes a lease, such as
//! "Claude · Fix Safari export" or "Claude · fast-ios", so `leases` and the
//! menu bar say which session holds a simulator instead of "claude[64076]".
//!
//! Worked out in the caller's process (the CLI or `fast-ios mcp`), never in
//! the daemon: it reads the caller's environment and working folder.
//!
//! In order:
//! 1. `FASTIOS_SESSION_LABEL`, as given.
//! 2. The agent (the first ancestor that is not a shell) and its session's
//!    name. For Claude Code, `~/.claude/sessions/<pid>.json` names the
//!    session: a name the user gave wins, then the title the Claude app
//!    shows in its sidebar (`claude-code-sessions/…/<hostSessionId>.json`),
//!    then the transcript's last `custom-title` (a rename) or `ai-title`,
//!    then the name Claude Code made from the folder ("fast-ios-c4"), which
//!    still tells two sessions in one repo apart.
//! 3. The agent and the project folder: the git root's name, else the
//!    working folder's.
//!
//! None when nothing fits; the lease then names the process, "claude[64076]".

use std::path::{Path, PathBuf};

use fios_core::model::ProcessRef;
use fios_host::{paths, process};

/// Overrides the label: `FASTIOS_SESSION_LABEL="Checkout tests" fast-ios lease`.
pub const LABEL_ENV: &str = "FASTIOS_SESSION_LABEL";

/// The longest title kept, in characters, before "…".
const MAX_TITLE: usize = 60;

/// The label for a lease taken from this process. See the module docs.
pub fn label() -> Option<String> {
    if let Some(l) = env(LABEL_ENV) {
        return Some(l);
    }
    let agent = process::owner_ancestor();
    let cwd = std::env::current_dir().ok();
    let title = agent.as_ref().and_then(|a| claude_title(a, cwd.as_deref()));
    compose(agent.as_ref().map(|a| a.name.as_str()), title.as_deref(), cwd.as_deref())
}

/// "Agent · title", else "Agent · project", else just the title or project.
pub fn compose(agent: Option<&str>, title: Option<&str>, cwd: Option<&Path>) -> Option<String> {
    let what = title.map(shorten).or_else(|| cwd.and_then(project_name))?;
    Some(match agent.and_then(agent_name) {
        Some(a) => format!("{a} · {what}"),
        None => what,
    })
}

/// "claude" → "Claude". Unknown programs keep their name; a bare runtime
/// such as node says nothing about the agent, so it is left out.
fn agent_name(process: &str) -> Option<String> {
    let known = [
        ("claude", "Claude"),
        ("codex", "Codex"),
        ("cursor", "Cursor"),
        ("cursor-agent", "Cursor"),
        ("gemini", "Gemini"),
        ("opencode", "OpenCode"),
        ("amp", "Amp"),
        ("aider", "Aider"),
        ("goose", "Goose"),
        ("windsurf", "Windsurf"),
        ("code", "VS Code"),
        ("zed", "Zed"),
        ("xcode", "Xcode"),
    ];
    let lower = process.to_lowercase();
    if let Some((_, name)) = known.iter().find(|(k, _)| *k == lower) {
        return Some((*name).to_string());
    }
    let runtimes = ["node", "bun", "deno", "python", "python3", "ruby", "launchd", "login", "sudo", "env"];
    (!process.is_empty() && !runtimes.contains(&lower.as_str()) && !lower.starts_with("python"))
        .then(|| process.to_string())
}

/// The git root's folder name, else the folder's own; None for `/` and home.
pub fn project_name(cwd: &Path) -> Option<String> {
    let root = cwd.ancestors().find(|d| d.join(".git").exists()).unwrap_or(cwd);
    if root == paths::home() {
        return None;
    }
    root.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty())
}

fn shorten(title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.chars().count() <= MAX_TITLE {
        return title;
    }
    let cut: String = title.chars().take(MAX_TITLE - 1).collect();
    format!("{}…", cut.trim_end())
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

// MARK: - Claude Code

/// `CLAUDE_CONFIG_DIR`, else `~/.claude`.
fn claude_dir() -> PathBuf {
    env("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| paths::home().join(".claude"))
}

/// The title of the Claude Code session `agent` runs, when it is Claude Code.
fn claude_title(agent: &ProcessRef, cwd: Option<&Path>) -> Option<String> {
    if !agent.name.eq_ignore_ascii_case("claude") && env("CLAUDECODE").is_none() {
        return None;
    }
    let dir = claude_dir();
    let session = Session::of(&dir, agent.pid);
    let user_name = session.as_ref().filter(|s| s.user_named).and_then(|s| s.name.clone()).filter(|n| !placeholder(n));
    user_name
        .or_else(|| session.as_ref().and_then(|s| s.host_id.as_deref()).and_then(app_title))
        .or_else(|| {
            let id = session.as_ref().and_then(|s| s.id.clone()).or_else(|| env("CLAUDE_CODE_SESSION_ID"))?;
            let transcript = transcript(&dir.join("projects"), Some(&id).filter(|id| safe_id(id))?, cwd)?;
            title_in(&std::fs::read_to_string(transcript).ok()?)
        })
        .or_else(|| session.and_then(|s| s.name).filter(|n| !placeholder(n)))
}

/// A title the Claude app gives every session before it has a real one,
/// "Local session (from a project)". It may show up as the session's name,
/// a rename or the app's title; it tells sessions apart no better than the
/// folder does, so the project folder is used instead.
fn placeholder(title: &str) -> bool {
    title.starts_with("Local session")
}

/// What `~/.claude/sessions/<pid>.json` says about the session `pid` runs.
/// It is current: it follows `/clear`, `/resume` and renames.
#[derive(Debug, Default, PartialEq)]
struct Session {
    id: Option<String>,
    name: Option<String>,
    /// `nameSource` is "user", not "derived" from the folder.
    user_named: bool,
    /// The Claude app's id for the session, when the app started it.
    host_id: Option<String>,
}

impl Session {
    fn of(dir: &Path, pid: i32) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(dir.join("sessions").join(format!("{pid}.json"))).ok()?)
    }

    fn parse(json: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        let text = |key: &str| v.get(key).and_then(|t| t.as_str()).map(str::trim).filter(|t| !t.is_empty());
        Some(Self {
            id: text("sessionId").map(str::to_string),
            name: text("name").map(str::to_string),
            user_named: text("nameSource") == Some("user"),
            host_id: text("hostSessionId").map(str::to_string),
        })
    }
}

/// The title the Claude app shows for a session it started:
/// `~/Library/Application Support/Claude/claude-code-sessions/<account>/<org>/<host id>.json`.
fn app_title(host_id: &str) -> Option<String> {
    if !safe_id(host_id) {
        return None;
    }
    let root = paths::home().join("Library/Application Support/Claude/claude-code-sessions");
    let file = format!("{host_id}.json");
    let found = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter_map(|account| std::fs::read_dir(account.path()).ok())
        .flat_map(|orgs| orgs.flatten())
        .map(|org| org.path().join(&file))
        .find(|p| p.is_file())?;
    app_title_in(&std::fs::read_to_string(found).ok()?)
}

/// `title` in the app's session file, unless it is still the app's
/// placeholder ("Local session (from a project)").
fn app_title_in(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let title = v.get("title")?.as_str()?.trim();
    (!title.is_empty() && !placeholder(title)).then(|| title.to_string())
}

/// A session id is a file name: letters, digits and dashes only.
fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Claude Code's folder name for a project: every character that is not a
/// letter or digit becomes "-", so /Users/me/my_app is -Users-me-my-app.
pub fn project_dir_name(cwd: &Path) -> String {
    cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// `<projects>/<cwd's folder>/<id>.jsonl`, else that file in any project
/// folder (the session may have started in another folder).
fn transcript(projects: &Path, id: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let file = format!("{id}.jsonl");
    if let Some(cwd) = cwd {
        let p = projects.join(project_dir_name(cwd)).join(&file);
        if p.is_file() {
            return Some(p);
        }
    }
    std::fs::read_dir(projects).ok()?.flatten().map(|e| e.path().join(&file)).find(|p| p.is_file())
}

/// The session's title in a transcript: the last rename (`custom-title`),
/// else the last generated title (`ai-title`).
pub fn title_in(transcript: &str) -> Option<String> {
    let mut custom = None;
    let mut generated = None;
    for line in transcript.lines().filter(|l| l.contains("-title\"")) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let text = |key: &str| {
            v.get(key).and_then(|t| t.as_str()).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string)
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("custom-title") => custom = text("customTitle").filter(|t| !placeholder(t)).or(custom),
            Some("ai-title") => {
                generated = text("aiTitle").or_else(|| text("title")).filter(|t| !placeholder(t)).or(generated)
            }
            _ => {}
        }
    }
    custom.or(generated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rename_beats_the_generated_title_and_the_last_one_wins() {
        let t = [
            r#"{"type":"user","message":{"content":"hi"}}"#,
            r#"{"type":"ai-title","aiTitle":"Fix login","sessionId":"S"}"#,
            r#"{"type":"custom-title","customTitle":"Checkout bug","sessionId":"S"}"#,
            r#"{"type":"ai-title","aiTitle":"Fix login flow","sessionId":"S"}"#,
            r#"{"type":"custom-title","customTitle":"Checkout crash","sessionId":"S"}"#,
        ]
        .join("\n");
        assert_eq!(title_in(&t).as_deref(), Some("Checkout crash"));
        let placeholder_rename =
            format!("{t}\n{}", r#"{"type":"custom-title","customTitle":"Local session (from a project)"}"#);
        assert_eq!(title_in(&placeholder_rename).as_deref(), Some("Checkout crash"));
    }

    #[test]
    fn the_generated_title_is_used_without_a_rename() {
        let t = "{\"type\":\"ai-title\",\"aiTitle\":\"Show session names\"}\nnot json -title\"\n";
        assert_eq!(title_in(t).as_deref(), Some("Show session names"));
        assert_eq!(title_in("{\"type\":\"user\"}"), None);
    }

    #[test]
    fn labels_name_the_agent_and_the_session() {
        let cwd = Path::new("/tmp/nowhere/fast-ios");
        assert_eq!(
            compose(Some("claude"), Some("Fix Safari export"), Some(cwd)).unwrap(),
            "Claude · Fix Safari export"
        );
        assert_eq!(compose(Some("claude"), None, Some(cwd)).unwrap(), "Claude · fast-ios");
        assert_eq!(compose(Some("node"), None, Some(cwd)).unwrap(), "fast-ios");
        assert_eq!(compose(Some("claude"), None, None), None);
        assert_eq!(compose(Some("claude"), None, Some(Path::new("/"))), None);
    }

    #[test]
    fn the_session_file_gives_the_id_and_the_name() {
        let s = Session::parse(r#"{"pid":1,"sessionId":"9f-1","name":"Colima disk","nameSource":"user"}"#).unwrap();
        assert_eq!(
            s,
            Session { id: Some("9f-1".into()), name: Some("Colima disk".into()), user_named: true, host_id: None }
        );
        let s = Session::parse(r#"{"sessionId":"9f-2","name":"fast-ios-c4","nameSource":"derived"}"#).unwrap();
        assert!(!s.user_named);
        assert_eq!(Session::parse("nope"), None);
        let s = Session::parse(r#"{"sessionId":"9f-3","hostSessionId":"local_feac-b1fd"}"#).unwrap();
        assert_eq!(s.host_id.as_deref(), Some("local_feac-b1fd"));
        assert!(safe_id("local_feac-b1fd"));
    }

    #[test]
    fn the_app_title_is_used_unless_it_is_the_placeholder() {
        assert_eq!(
            app_title_in(r#"{"title":"Build missing HQ iOS features"}"#).as_deref(),
            Some("Build missing HQ iOS features")
        );
        assert_eq!(app_title_in(r#"{"title":"Local session (from a project)"}"#), None);
        assert_eq!(app_title_in(r#"{"other":1}"#), None);
    }

    #[test]
    fn long_titles_are_cut() {
        let long = "word ".repeat(30);
        let l = compose(None, Some(&long), None).unwrap();
        assert_eq!(l.chars().count(), MAX_TITLE);
        assert!(l.ends_with('…'));
    }

    #[test]
    fn project_folders_are_named_like_claude_code_does() {
        assert_eq!(project_dir_name(Path::new("/Users/me/Sandbox/my_app.v2")), "-Users-me-Sandbox-my-app-v2");
    }

    #[test]
    fn the_transcript_is_found_by_session_id() {
        let projects = tempfile::tempdir().unwrap();
        let other = projects.path().join("-somewhere-else");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("abc-123.jsonl"), "{\"type\":\"ai-title\",\"aiTitle\":\"T\"}").unwrap();
        let found = transcript(projects.path(), "abc-123", Some(Path::new("/x/y"))).unwrap();
        assert_eq!(title_in(&std::fs::read_to_string(found).unwrap()).as_deref(), Some("T"));
        assert!(!safe_id("../etc/passwd"));
    }
}
