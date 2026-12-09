//! "Did you mean …?" for a mistyped command, subcommand or option, and the
//! aliases that run a command under a second name (`upgrade` is `update`).
//!
//! The match is clap's own rule (Jaro similarity above 0.7, best first),
//! plus "is a prefix of", so that `sl` still finds `slim`.

/// Other names that run a command, as `(alias, command)`. Kept out of the
/// help and the completions: they catch habits from other tools.
pub const ALIASES: [(&str, &str); 2] = [("upgrade", "update"), ("screenshot", "shot")];

/// The command an alias stands for, or the word itself.
pub fn resolve_alias(word: &str) -> &str {
    ALIASES.iter().find(|(alias, _)| *alias == word).map(|(_, command)| *command).unwrap_or(word)
}

/// The candidates close to `typed`, closest first, at most three.
pub fn similar<'a>(typed: &str, candidates: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let typed_bare = typed.trim_start_matches('-');
    if typed_bare.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, &'a str)> = candidates
        .into_iter()
        .filter(|c| *c != typed)
        .filter_map(|c| {
            let bare = c.trim_start_matches('-');
            let score = strsim::jaro(typed_bare, bare);
            let prefix = typed_bare.chars().count() >= 2 && bare.starts_with(typed_bare);
            (score > 0.7 || prefix).then_some((if prefix { 1.0 + score } else { score }, c))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<&'a str> = Vec::new();
    for (_, c) in scored {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out.truncate(3);
    out
}

/// ` Did you mean a, b or c?` with a leading space, or nothing.
pub fn did_you_mean(close: &[&str]) -> String {
    match close {
        [] => String::new(),
        [one] => format!(" Did you mean {one}?"),
        [init @ .., last] => format!(" Did you mean {} or {last}?", init.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_words_are_found_best_first() {
        let commands = ["update", "uninstall", "status", "shot", "slim", "run"];
        assert_eq!(similar("updte", commands), ["update"]);
        assert_eq!(similar("sl", commands), ["slim"]);
        assert_eq!(similar("stauts", commands), ["status"]);
        assert!(similar("zzz", commands).is_empty());
        assert!(similar("", commands).is_empty());
    }

    #[test]
    fn options_compare_without_dashes() {
        let flags = ["--dry-run", "--json", "--help", "--set"];
        assert_eq!(similar("--dryrun", flags), ["--dry-run"]);
        assert_eq!(similar("--jsno", flags), ["--json"]);
        assert!(similar("--", flags).is_empty());
    }

    #[test]
    fn the_sentence() {
        assert_eq!(did_you_mean(&[]), "");
        assert_eq!(did_you_mean(&["slim"]), " Did you mean slim?");
        assert_eq!(did_you_mean(&["a", "b"]), " Did you mean a or b?");
        assert_eq!(did_you_mean(&["a", "b", "c"]), " Did you mean a, b or c?");
    }

    #[test]
    fn aliases_name_real_commands() {
        assert_eq!(resolve_alias("upgrade"), "update");
        assert_eq!(resolve_alias("status"), "status");
        for (alias, command) in ALIASES {
            assert!(crate::spec::find(command).is_some(), "{alias} -> {command}");
            assert!(crate::spec::find(alias).is_none(), "{alias} shadows a command");
        }
    }
}
