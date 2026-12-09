//! From the command line to a command: the order of checks the Swift
//! `main.swift` had, kept exactly, because the golden output depends on it.
//!
//! 1. An unknown option stops everything before anything runs (exit 64).
//! 2. `--set <path>` picks (and creates) the device set.
//! 3. `--version`, the first-run welcome, `fast-ios` alone (home).
//! 4. Per-command `--help`, then the commands that print their own output
//!    (on, off, update, uninstall, help, heal), then every command with an
//!    MCP tool prints that tool's JSON under `--json`, then text output.

use serde_json::Value;

use fios_core::{FiosError, Result};

use crate::commands;
use crate::context::{self, Ctx};
use crate::errors::{self, exit};
use crate::{args, help, hidden, optcheck, output, spec, style, tools};

/// The whole program: returns the exit status.
pub fn main(argv: Vec<String>) -> i32 {
    style::init(&argv);
    init_logging();
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            output::error(&format!("could not start: {e}"));
            return exit::FAILURE;
        }
    };
    let usage = crate::usage::Usage::start(&argv);
    let code = runtime.block_on(async move {
        let ctx = Ctx::new(argv);
        tokio::select! {
            code = run_and_report(ctx) => code,
            // Ctrl-C drops the running command's future, which kills the
            // process groups of the tools it started (fios-host).
            _ = tokio::signal::ctrl_c() => exit::INTERRUPTED,
        }
    });
    usage.finish(code);
    code
}

/// Logs go to stderr, off unless FASTIOS_LOG asks (such as FASTIOS_LOG=debug).
fn init_logging() {
    let Ok(filter) = std::env::var("FASTIOS_LOG") else { return };
    let filter = tracing_subscriber::EnvFilter::try_new(filter).unwrap_or_else(|_| "warn".into());
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).without_time().try_init();
}

async fn run_and_report(mut ctx: Ctx) -> i32 {
    match run(&mut ctx).await {
        Ok(code) => code,
        Err(e) => errors::report(&ctx, &e),
    }
}

/// Runs the command line; returns the exit status of a command that
/// finished (it printed its own output), or the error to report.
pub async fn run(ctx: &mut Ctx) -> Result<i32> {
    // An alias (`upgrade`) runs its command (`update`) from here on.
    if let Some(i) = command_index(&ctx.argv) {
        let real = crate::suggest::resolve_alias(&ctx.argv[i]).to_string();
        ctx.argv[i] = real;
    }
    let mut raw = ctx.argv.clone();
    // An unknown option stops everything before anything runs.
    if let Some(bad) = optcheck::first_unknown(&raw) {
        return Err(FiosError::usage(optcheck::message(&bad)));
    }
    // `--set <path>` picks a custom device set for every simctl call.
    if let Some(i) = raw.iter().position(|w| w == "--set")
        && i + 1 < raw.len()
    {
        ctx.device_set = Some(context::use_device_set(&raw[i + 1])?);
        raw.drain(i..=i + 1);
    }
    let verbose = raw.iter().any(|w| w == "--verbose");
    // Read by the style layer at start-up.
    raw.retain(|w| w != "--verbose" && w != "--no-color");
    if matches!(raw.first().map(String::as_str), Some("--version" | "version")) {
        if ctx.json {
            output::json(&serde_json::json!({"schemaVersion": fios_core::SCHEMA_VERSION, "version": crate::VERSION}));
        } else {
            output::line(format!("fast-ios {}", crate::VERSION));
        }
        return Ok(exit::OK);
    }
    // Only a person at a terminal is welcomed; never the helper (its stderr is the log).
    if ctx.is_person && !matches!(raw.first().map(String::as_str), Some("mcp" | "completions" | "_agent")) {
        commands::simple::welcome_once();
    }
    // `fast-ios` alone is the product: a short status and the one next step.
    let command = match raw.first() {
        Some(c) if raw != ["--json"] => c.clone(),
        _ => {
            if ctx.json {
                let status = crate::engine::tool(ctx, "status", Default::default(), None).await?;
                output::json(&status);
                return Ok(exit::OK);
            }
            return commands::simple::home(ctx, verbose).await;
        }
    };
    let rest: Vec<String> = raw[1..].to_vec();
    let scan = args::scan_simple(&rest);
    let has_flag = |f: &str| scan.flags.iter().any(|w| w == f);

    // `fast-ios <command> --help` and `fast-ios help <command>`.
    let help_target = if command == "help" {
        rest.first().map(|w| crate::suggest::resolve_alias(w).to_string()).unwrap_or_default()
    } else {
        command.clone()
    };
    let wants_help = command == "help" || has_flag("--help") || raw.iter().any(|w| w == "-h");
    if wants_help && let Some(spec) = spec::find(&help_target).or_else(|| hidden::find(&help_target)) {
        output::line(help::command_help(spec, style::out()));
        return Ok(exit::OK);
    }

    // The two-word feature, the background helper, and help.
    match command.as_str() {
        "on" | "off" if has_flag("--dry-run") => {
            if !scan.positional.is_empty() {
                return Err(FiosError::usage(
                    "--dry-run works with `fast-ios on` and `fast-ios off` alone, not with a simulator. Nothing was changed.",
                ));
            }
            return commands::simple::dry_run(ctx, command == "on").await;
        }
        "on" => return commands::simple::on(ctx, verbose).await,
        "off" if scan.positional.is_empty() => return commands::simple::off_all(ctx, verbose).await,
        "_agent" => return commands::simple::agent(ctx).await,
        "update" => return commands::update::run(ctx, has_flag("--check")).await,
        "uninstall" if !ctx.json => return commands::simple::uninstall(ctx, has_flag("--dry-run")).await,
        "uninstall" => {
            return Err(FiosError::usage(
                "uninstall has no --json output: run it in a terminal so you can read what it removes. Nothing was changed.",
            ));
        }
        "help" | "--help" | "-h" if !ctx.json => {
            output::line(help::grouped_for_stdout());
            return Ok(exit::OK);
        }
        "daemon" => return commands::daemon::daemon(ctx, &rest).await,
        "events" => return commands::daemon::events(ctx).await,
        "lane" => return commands::lane::run(ctx, &rest).await,
        "analytics" => return crate::usage::command(ctx, &scan.positional),
        _ => {}
    }
    // heal streams events; its MCP tool is the bounded, all-at-once form.
    if command == "heal" {
        return commands::heal::run(ctx, &rest).await;
    }
    // Every command registered as an MCP tool prints that tool's JSON.
    if ctx.json
        && let Some(tool) = tools::named(&command)
    {
        return tool_json(ctx, tool, &rest).await;
    }

    match command.as_str() {
        "run" => commands::new::run(ctx, &rest).await,
        "apps" => commands::apps::run(ctx, &rest).await,
        "bench" => commands::new::bench(ctx, &rest).await,
        "doctor" => commands::new::doctor(ctx).await,
        "pool" => commands::new::pool(ctx, &rest).await,
        "template" => commands::template::run(ctx, &rest).await,
        "completions" => {
            let Some(shell) = scan.positional.first() else {
                return Err(errors::usage(ctx, "completions needs a shell: zsh, fish or bash"));
            };
            output::raw(crate::completions::script(shell)?);
            Ok(exit::OK)
        }
        "mcp" => {
            crate::engine::mcp_server(ctx).await?;
            Ok(exit::OK)
        }
        "profile" => commands::core::profile(ctx, &rest).await,
        "slim" => commands::core::slim(ctx, &rest).await,
        "off" => commands::core::off(ctx, &rest, verbose).await,
        "status" => commands::core::status(ctx, verbose).await,
        "measure" => commands::core::measure(ctx, &rest).await,
        "watch" => commands::core::watch(ctx, &rest).await,
        "shot" => commands::shot::run(ctx, &rest).await,
        "catalog" => commands::core::catalog(ctx),
        "lease" | "release" | "leases" => commands::lease::run(ctx, &command, &rest).await,
        "repairs" => commands::core::repairs(ctx, &rest).await,
        "help" | "--help" | "-h" => {
            output::json(&help::help_json());
            Ok(exit::OK)
        }
        _ => {
            let close = crate::suggest::similar(&command, spec::commands().iter().map(|c| c.name));
            let stop = if close.is_empty() { "" } else { "." };
            let did_you_mean = crate::suggest::did_you_mean(&close);
            Err(errors::usage(ctx, &format!("unknown command {command}{stop}{did_you_mean}")))
        }
    }
}

/// Where the command word is: the first word that is not an option or the
/// value of `--set`.
fn command_index(words: &[String]) -> Option<usize> {
    let mut i = 0;
    while i < words.len() {
        if words[i] == "--set" {
            i += 2;
        } else if words[i].starts_with('-') {
            i += 1;
        } else {
            return Some(i);
        }
    }
    None
}

/// `--json` for a command with an MCP tool: the tool's arguments from the
/// command line, the tool's JSON on stdout.
async fn tool_json(ctx: &Ctx, tool: &tools::ToolSpec, words: &[String]) -> Result<i32> {
    let arguments = tools::cli_arguments(tool, words)?;
    tools::check_required(tool, &arguments)?;
    // run and lease say on stderr while they wait for memory.
    let wait_log: Option<crate::engine::Log<'_>> =
        if matches!(tool.name, "run" | "lease") { Some(&output::progress) } else { None };
    let result = crate::engine::tool(ctx, tool.name, arguments, wait_log).await?;
    output::json(&result);
    // A refused lease is an answer, not an error, but scripts need to tell.
    if result.get("status").and_then(Value::as_str) == Some("refused") {
        return Ok(exit::REFUSED);
    }
    if result.get("ok").and_then(Value::as_bool) == Some(false) {
        return Ok(exit::FAILURE);
    }
    Ok(exit::OK)
}
