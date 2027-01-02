//! Higher-level operations: run, heal, auto mode, doctor, bench, self-update.
//!
//! Every tool runs through `fios_host::shell` (tests fake it with
//! `with_spawner`), state lives in `fios_host::paths::state_dir()`, and
//! time comes from `fios_host::clock::now()`.
//!
//! # Public API
//!
//! Healing:
//! - [`heal_store`] - `HealEvent` (repairs.jsonl lines and `heal --json`
//!   events), `record`, `repairs(udid, bundle_id, limit)`, `learn`,
//!   `forget`, `learned`, `learned_for`, `learned_labels`, `learned_path`,
//!   `repairs_path`, `lock_path` (learned.json writes hold `leases.lock`,
//!   like the Swift version).
//! - [`healer`] - the commands `heal(simulator, app, seconds, cooldown,
//!   max_repairs, emit) -> HealOutput` and `repairs(udid, bundle_id, limit)
//!   -> RepairsOutput`; `run` (one app) and `run_for_user_apps` (what the
//!   helper runs), `heal_booted_simulators` (`watch --heal`);
//!   `HealSession` (`for_app`, `for_user_apps`, `log_command`, `started`,
//!   `on_log_chunk`, `on_log_line`, `on_log_end`, `on_failure`, `stopped`,
//!   `follow`) for a caller that owns the log stream; the pure parts
//!   `failure`, `failure_in`, `compact_line`, `failed_service`,
//!   `LineSplitter`, `HealDecider`/`Decision`, `HealOptions`; `enable_live`,
//!   `app_identity`, `identity_of`, `UserApps`, `parse_user_apps`,
//!   `HealingSet`, `event_line` (the text `heal` prints).
//!
//! Auto mode (`fast-ios on` / `off` and the background helper):
//! - [`auto_mode`] - `AutoModeConfig` (`new`, `from_environment`,
//!   `helper_arguments` defaulting to `DAEMON_ARGUMENTS`, `plist_path`,
//!   `service`, `program_arguments`); `status`, `plan`, `turn_on`,
//!   `turn_off` (all take a `LaunchctlRunner`: `SystemLaunchctl` in
//!   production); results `AutoModeStatus`, `AutoModePlan`,
//!   `AutoModeOnResult`, `AutoModeOffResult`, `AutoModeError` (converts into
//!   `FiosError` with the kind as code); JSON `OnOutput`, `OffAutoOutput`,
//!   `SwitchDryRunOutput`; `general_profile`, `other_slimming_agents`,
//!   `other_fast_ios_agents`, `install_agent`, `agent_plist`,
//!   `is_installed_as_configured`, `profile_for`, `make_simulators_light`,
//!   `make_simulators_full`, `restore_lost_light`, `is_executable_file`.
//!   The helper: `Helper` (`tick`, `on_new_device`, `lighten_stopped`,
//!   `restore_lost_light`, `heal_running`, `trim_pool`), `run_agent` (the
//!   whole loop, for `_agent` and the daemon), `HelperEvent` (`log_line`),
//!   `EventSink`, `timestamped`, and `PoolTrimmer`: the injection point for
//!   the lease crate's idle trim.
//! - [`watcher`] - `DeviceSetWatcher` (`run`, `scan`, `for_device_set`,
//!   `watch_root`), `Scan::handle`, `NewDevice`, `folder_events`,
//!   `device_folders`, `wait_for_device_plist`, `common_ancestor`.
//!
//! Doctor:
//! - [`doctor`] - `run(switch_config) -> DoctorOutput`, `run_with`,
//!   `DoctorCheck`, each check (`xcode_check`, `runtime_check`,
//!   `memory_check`, `disk_check`, `state_check`, `simslim_check`,
//!   `switch_check`) and `first_launch_check`.
//!
//! Updates and integrations:
//! - [`self_update`] - `update(&UpdateRequest) -> UpdateOutput` with `Said`
//!   lines for the CLI to style; `method`, `Method`, `is_newer`,
//!   `latest_version` (`FASTIOS_LATEST_VERSION`, `override_latest_version`),
//!   `parse_latest`, `run_visible`, `installed_version`, `next_step`,
//!   `menu_bar_app_running`.
//! - [`homebrew_app`] - `app_path`, `not_open_hint`, `not_open_hint_with`.
//! - [`claude_code_plugin`] - `status`, `locate`, `find_claude`,
//!   `path_from_shell`, `plugin_state`, `connect_steps`, `connect`,
//!   `marketplace_source`, `error_text`, `run_claude`.
#![forbid(unsafe_code)]

pub mod auto_mode;
pub mod bench;
pub mod claude_code_plugin;
pub mod doctor;
pub mod heal_store;
pub mod healer;
pub mod homebrew_app;
pub mod run;
pub mod run_mac;
pub mod self_update;
pub mod watcher;

#[cfg(test)]
mod testutil;
