//! From the command line to a command.
//!
//! 1. clap parses the line: an unknown command or option, or a missing
//!    value, stops everything before anything runs (exit 64); `--help`
//!    prints and exits 0.
//! 2. `--set <path>` picks (and creates) the device set.
//! 3. `--version`, the first-run welcome, `fast-ios` alone (home).
//! 4. The commands that print their own output (on, off, update, uninstall,
//!    help, heal), then every command with an MCP tool prints that tool's
//!    JSON under `--json`, then text output.

use serde_json::Value;

use fios_core::{FiosError, Result};

use crate::args::{self, Parsed};
use crate::commands;
use crate::context::{self, Ctx};
use crate::errors::{self, exit};
use crate::{help, output, style, tools};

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
    // clap reads the whole line before anything runs: an unknown command or
    // option stops here, with a "did you mean" tip when one is close.
    let matches = match args::parse(&ctx.argv) {
        Ok(m) => m,
        Err(e) => return Ok(clap_error(ctx, &e)),
    };
    let (name, p) = match matches.subcommand() {
        Some((name, sub)) => (Some(name.to_string()), Parsed::new(Some(name), sub.clone())),
        None => (None, Parsed::new(None, matches.clone())),
    };
    let top = Parsed::new(None, matches.clone());
    // `--set <path>` picks a custom device set for every simctl call.
    if let Some(set) = p.value("--set").or_else(|| top.value("--set")) {
        ctx.device_set = Some(context::use_device_set(&set)?);
    }
    let verbose = ctx.verbose;
    if top.has("--version") || name.as_deref() == Some("version") {
        if ctx.json {
            output::json(&serde_json::json!({"schemaVersion": fios_core::SCHEMA_VERSION, "version": crate::VERSION}));
        } else {
            output::line(format!("fast-ios {}", crate::VERSION));
        }
        return Ok(exit::OK);
    }
    // Only a person at a terminal is welcomed; never the helper (its stderr is the log).
    if ctx.is_person && !matches!(name.as_deref(), Some("mcp" | "completions" | "_agent" | "_after-update")) {
        commands::simple::welcome_once();
    }
    // `fast-ios` alone is the product: a short status and the one next step.
    let Some(command) = name else {
        if ctx.json {
            let status = crate::engine::tool(ctx, "status", Default::default(), None).await?;
            output::json(&status);
            return Ok(exit::OK);
        }
        return commands::simple::home(ctx, verbose).await;
    };
    let positional = p.positional();

    // The two-word feature, the background helper, and help.
    match command.as_str() {
        "help" if ctx.json => {
            output::json(&help::help_json());
            return Ok(exit::OK);
        }
        "help" => {
            print_help(args::long_help(p.first_positional().as_deref()));
            return Ok(exit::OK);
        }
        "on" | "off" if p.has("--dry-run") => {
            if !positional.is_empty() {
                return Err(FiosError::usage(
                    "--dry-run works with `fast-ios on` and `fast-ios off` alone, not with a simulator. Nothing was changed.",
                ));
            }
            return commands::simple::dry_run(ctx, command == "on").await;
        }
        "on" => return commands::simple::on(ctx, verbose).await,
        "off" if positional.is_empty() => return commands::simple::off_all(ctx, verbose).await,
        "_agent" => return commands::simple::agent(ctx).await,
        "_after-update" => return commands::update::after(ctx).await,
        "update" => return commands::update::run(ctx, p.has("--check")).await,
        "uninstall" if !ctx.json => return commands::simple::uninstall(ctx, p.has("--dry-run")).await,
        "uninstall" => {
            return Err(FiosError::usage(
                "uninstall has no --json output: run it in a terminal so you can read what it removes. Nothing was changed.",
            ));
        }
        "daemon" => return commands::daemon::daemon(ctx, &p).await,
        "events" => return commands::daemon::events(ctx).await,
        "lane" => return commands::lane::run(ctx, &p).await,
        "run" if p.has("--mac") => return commands::run_mac::run(ctx, &p).await,
        "analytics" => return crate::usage::command(ctx, &positional),
        _ => {}
    }
    // heal streams events; its MCP tool is the bounded, all-at-once form.
    if command == "heal" {
        return commands::heal::run(ctx, &p).await;
    }
    // Every command registered as an MCP tool prints that tool's JSON.
    if ctx.json
        && let Some(tool) = tools::named(&command)
    {
        return tool_json(ctx, tool, &p).await;
    }

    match command.as_str() {
        "run" => commands::new::run(ctx, &p).await,
        "apps" => commands::apps::run(ctx, &p).await,
        "bench" => commands::new::bench(ctx, &p).await,
        "doctor" => commands::new::doctor(ctx).await,
        "pool" => commands::new::pool(ctx, &p).await,
        "template" => commands::template::run(ctx, &p).await,
        "completions" => {
            output::raw(args::completions(&positional.first().cloned().unwrap_or_default())?);
            Ok(exit::OK)
        }
        "mcp" => {
            crate::engine::mcp_server(ctx).await?;
            Ok(exit::OK)
        }
        "profile" => commands::core::profile(ctx, &p).await,
        "slim" => commands::core::slim(ctx, &p).await,
        "off" => commands::core::off(ctx, &p, verbose).await,
        "status" => commands::core::status(ctx, verbose).await,
        "measure" => commands::core::measure(ctx, &p).await,
        "watch" => commands::core::watch(ctx, &p).await,
        "shot" => commands::shot::run(ctx, &p).await,
        "catalog" => commands::core::catalog(ctx),
        "lease" | "release" | "leases" => commands::lease::run(ctx, &command, &p).await,
        "fold" => commands::fold::run(ctx, &p).await,
        "repairs" => commands::core::repairs(ctx, &p).await,
        other => Err(FiosError::internal(format!("no handler for the command {other}"))),
    }
}

/// A clap "error": help and the version print and succeed; a real error
/// prints clap's message (JSON with `--json`) and exits 64.
fn clap_error(ctx: &Ctx, e: &clap::Error) -> i32 {
    if args::is_display(e) {
        print_help(e.render());
        return exit::OK;
    }
    if ctx.json {
        output::json(&FiosError::usage(format!("{} Nothing was changed.", args::one_line(e))).to_json());
    } else {
        // clap's own message, tip and usage, plus the promise every usage error makes.
        let text = e.render();
        let text = if style::err().is_plain() { text.to_string() } else { text.ansi().to_string() };
        output::raw_err(text.replacen("For more information", "Nothing was changed. For more information", 1));
    }
    exit::USAGE
}

/// Help on stdout, coloured when stdout gets colour.
fn print_help(text: clap::builder::StyledStr) {
    if style::out().is_plain() {
        output::raw(text.to_string());
    } else {
        output::raw(text.ansi().to_string());
    }
}

/// `--json` for a command with an MCP tool: the tool's arguments from the
/// command line, the tool's JSON on stdout.
async fn tool_json(ctx: &Ctx, tool: &tools::ToolSpec, p: &Parsed) -> Result<i32> {
    let arguments = tools::arguments(tool, p)?;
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
