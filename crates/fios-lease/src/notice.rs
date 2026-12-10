//! Telling people why a simulator is slow to come: `memory-notice.json` in
//! the state folder (the menu bar and `status` read it) and a macOS
//! notification when requests start waiting for memory, get their
//! simulator after a wait, or give up.
//!
//! Every waiting request rewrites the notice from the shared lease table,
//! so whichever wrote last describes everyone. A notice not rewritten for
//! [`STALE_AFTER`] seconds is over (its writers exited).

use fios_core::Date;
use fios_core::model::{LeaseState, MemoryNotice, MemoryStatus};
use fios_host::{Cmd, clock, fsx, paths};

use crate::{reclaim, store};

/// Seconds after which an unrefreshed notice no longer shows.
pub const STALE_AFTER: i64 = 20;

/// Least time between two macOS notifications, in seconds.
const NOTIFY_EVERY: i64 = 60;

/// How many recent actions the notice keeps.
const KEEP_ACTIONS: usize = 6;

pub fn path() -> std::path::PathBuf {
    paths::state_file("memory-notice.json")
}

fn lock_path() -> std::path::PathBuf {
    paths::state_file("memory-notice.lock")
}

/// The notice, when one is active and fresh.
pub fn current() -> Option<MemoryNotice> {
    let n: MemoryNotice = fsx::read_json(&path())?;
    is_live(&n, clock::now()).then_some(n)
}

/// Active and written in the last [`STALE_AFTER`] seconds.
pub fn is_live(n: &MemoryNotice, now: Date) -> bool {
    n.active && (now - n.updated_at).num_seconds() <= STALE_AFTER
}

fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (1, x) if x != 11 => "st",
        (2, x) if x != 12 => "nd",
        (3, x) if x != 13 => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// The notice for `state`'s waiting requests. Pure.
pub fn compose(state: &LeaseState, memory: &MemoryStatus, actions: &[String], now: Date) -> MemoryNotice {
    let waiting: Vec<_> = state.queue.iter().filter(|t| t.waiting_for.is_some()).collect();
    let for_memory = waiting.iter().any(|t| t.waiting_for.as_deref() == Some("memory"));
    let n = waiting.len();
    let agents = if n == 1 { "1 agent is".to_string() } else { format!("{n} agents are") };
    let title = if for_memory {
        format!(
            "Mac memory is low ({}, {} MB free): {agents} waiting for a simulator",
            memory.pressure, memory.available_mb
        )
    } else if n > 0 {
        format!("{agents} waiting for a simulator")
    } else {
        "No agent is waiting for a simulator".to_string()
    };
    let who: Vec<String> = waiting
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let secs = (now - t.enqueued_at).num_seconds().max(0);
            format!("{} ({}, {} s)", t.owner, ordinal(i + 1), secs)
        })
        .collect();
    let mut detail = String::new();
    if !who.is_empty() {
        detail.push_str(&format!("Waiting: {}. ", who.join(", ")));
    }
    if for_memory {
        if actions.is_empty() {
            detail.push_str(
                "Nothing idle was left to shut down, so fast-ios waits for memory to free up or for a simulator to be released, then starts one at once. Quitting a large app or releasing a simulator helps.",
            );
        } else {
            detail.push_str(&format!(
                "fast-ios freed memory: {}. It starts a simulator as soon as memory allows.",
                actions.join("; ")
            ));
        }
    } else if n > 0 {
        detail.push_str("Each gets a simulator as soon as one is released.");
    }
    MemoryNotice {
        active: n > 0,
        title,
        detail: detail.trim_end().to_string(),
        waiting: n as i64,
        actions: actions.to_vec(),
        updated_at: now,
        notified_at: None,
    }
}

/// Rewrites the notice from the lease table, adding `new_actions`. Returns
/// it. Errors are ignored: the notice is only for display.
pub fn refresh(memory: &MemoryStatus, new_actions: &[String]) -> Option<MemoryNotice> {
    fsx::with_lock(&lock_path(), || {
        let old: Option<MemoryNotice> = fsx::read_json(&path());
        let now = clock::now();
        let mut actions: Vec<String> = old
            .as_ref()
            .filter(|o| (now - o.updated_at).num_seconds() <= STALE_AFTER * 6)
            .map(|o| o.actions.clone())
            .unwrap_or_default();
        actions.extend(new_actions.iter().cloned());
        let skip = actions.len().saturating_sub(KEEP_ACTIONS);
        actions.drain(..skip);
        let mut state = store::load();
        store::reap(&mut state);
        let mut n = compose(&state, memory, &actions, now);
        n.notified_at = old.and_then(|o| o.notified_at);
        if !n.active {
            n.actions.clear();
        }
        fsx::write_json_pretty(&path(), &n)?;
        Ok(n)
    })
    .ok()
}

/// `FASTIOS_NOTIFY=0` turns macOS notifications off.
fn notifications_enabled() -> bool {
    cfg!(target_os = "macos")
        && reclaim::on_real_host()
        && !matches!(std::env::var("FASTIOS_NOTIFY").as_deref(), Ok("0" | "false" | "no" | "off"))
}

/// Claims the right to notify now: at most one notification every
/// [`NOTIFY_EVERY`] seconds across every fast-ios process, unless `always`.
fn claim_notification(always: bool) -> bool {
    fsx::with_lock(&lock_path(), || {
        let Some(mut n) = fsx::read_json::<MemoryNotice>(&path()) else { return Ok(always) };
        let now = clock::now();
        if !always && n.notified_at.is_some_and(|t| (now - t).num_seconds() < NOTIFY_EVERY) {
            return Ok(false);
        }
        n.notified_at = Some(now);
        fsx::write_json_pretty(&path(), &n)?;
        Ok(true)
    })
    .unwrap_or(false)
}

/// AppleScript string literal.
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The `osascript -e` line for a notification.
pub fn script(title: &str, body: &str) -> String {
    format!("display notification {} with title \"fast-ios\" subtitle {}", quoted(body), quoted(title))
}

/// Posts a macOS notification (rate-limited unless `always`). Does nothing
/// off macOS, in tests, or with `FASTIOS_NOTIFY=0`.
pub async fn notify(title: &str, body: &str, always: bool) {
    if !notifications_enabled() || !claim_notification(always) {
        return;
    }
    let cmd = Cmd::new("/usr/bin/osascript")
        .args(["-e", script(title, body).as_str()])
        .timeout(std::time::Duration::from_secs(5))
        .unchecked();
    let _ = fios_host::run(cmd).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use fios_core::model::{LeaseTicket, ProcessRef};

    fn mem() -> MemoryStatus {
        MemoryStatus { available_mb: 900, total_mb: 24_576, pressure: "warning".into() }
    }

    fn waiter(owner: &str, why: &str, secs_ago: i64) -> LeaseTicket {
        let mut t = LeaseTicket::new(
            owner.into(),
            ProcessRef { pid: 1, start_time: 0.0, name: "x".into() },
            owner.into(),
            clock::now() - chrono::Duration::seconds(secs_ago),
            Some(String::new()),
        );
        t.waiting_for = Some(why.into());
        t
    }

    #[test]
    fn the_notice_names_the_waiters_in_order_and_what_was_freed() {
        let mut state = LeaseState::default();
        state.queue.push(waiter("Claude · Fix login", "memory", 45));
        state.queue.push(waiter("claude[42]", "queue", 10));
        let n =
            compose(&state, &mem(), &["shut down idle simulator A (free, and memory is short)".into()], clock::now());
        assert!(n.active);
        assert_eq!(n.waiting, 2);
        assert_eq!(n.title, "Mac memory is low (warning, 900 MB free): 2 agents are waiting for a simulator");
        assert!(
            n.detail.starts_with("Waiting: Claude · Fix login (1st, 45 s), claude[42] (2nd, 10 s). "),
            "{}",
            n.detail
        );
        assert!(n.detail.contains("fast-ios freed memory: shut down idle simulator A"), "{}", n.detail);
    }

    #[test]
    fn with_nothing_to_free_it_says_what_helps() {
        let mut state = LeaseState::default();
        state.queue.push(waiter("a", "memory", 1));
        let n = compose(&state, &mem(), &[], clock::now());
        assert_eq!(n.title, "Mac memory is low (warning, 900 MB free): 1 agent is waiting for a simulator");
        assert!(n.detail.contains("Quitting a large app or releasing a simulator helps."));
    }

    #[test]
    fn an_old_notice_is_over_and_an_empty_queue_is_inactive() {
        let n = compose(&LeaseState::default(), &mem(), &[], clock::now());
        assert!(!n.active);
        let mut state = LeaseState::default();
        state.queue.push(waiter("a", "held", 1));
        let mut n = compose(&state, &mem(), &[], clock::now());
        assert_eq!(n.title, "1 agent is waiting for a simulator");
        assert!(is_live(&n, clock::now()));
        n.updated_at = clock::now() - chrono::Duration::seconds(STALE_AFTER + 1);
        assert!(!is_live(&n, clock::now()));
    }

    #[test]
    fn the_script_escapes_quotes() {
        assert_eq!(
            script("Low \"memory\"", "a\\b"),
            r#"display notification "a\\b" with title "fast-ios" subtitle "Low \"memory\"""#
        );
    }
}
