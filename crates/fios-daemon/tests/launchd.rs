//! Installing the LaunchAgent against the fake Mac's launchctl.

use fios_daemon::launchd::{self, AgentConfig, DEFAULT_LABEL, InstallStep};
use fios_fake::FakeMac;
use fios_host::Cmd;

fn config(mac: &FakeMac) -> AgentConfig {
    AgentConfig {
        label: DEFAULT_LABEL.into(),
        executable: "/opt/homebrew/bin/fast-ios".into(),
        device_set: None,
        log_file: mac.home().join("Library/Logs/fast-ios.log"),
        launch_agents_dir: mac.home().join("Library/LaunchAgents"),
        environment: Vec::new(),
    }
}

/// The Swift helper as `fast-ios on` installed it.
async fn install_legacy_helper(c: &AgentConfig) {
    let mut d = plist::Dictionary::new();
    d.insert("Label".into(), plist::Value::String(c.label.clone()));
    d.insert(
        "ProgramArguments".into(),
        plist::Value::Array(vec![
            plist::Value::String(c.executable.to_string_lossy().into_owned()),
            plist::Value::String("_agent".into()),
        ]),
    );
    d.insert("KeepAlive".into(), plist::Value::Boolean(true));
    std::fs::create_dir_all(&c.launch_agents_dir).unwrap();
    plist::Value::Dictionary(d).to_file_xml(c.plist_path()).unwrap();
    let path = c.plist_path().to_string_lossy().into_owned();
    fios_host::run(Cmd::new("/bin/launchctl").args(["bootstrap", "gui/501", path.as_str()])).await.unwrap();
}

#[tokio::test]
async fn install_replaces_the_swift_helper_then_is_idempotent() {
    let mac = FakeMac::new();
    let c = config(&mac);
    mac.scope(async {
        install_legacy_helper(&c).await;
        assert!(launchd::read_installed(&c.plist_path()).unwrap().is_legacy_helper());
        assert!(launchd::is_loaded(&c).await.unwrap());

        let report = launchd::install(&c).await.unwrap();
        assert_eq!(report.domain, "gui/501");
        assert!(report.plan.replaces_legacy_helper);
        assert_eq!(
            report.plan.steps,
            vec![InstallStep::Bootout, InstallStep::WritePlist, InstallStep::Bootstrap, InstallStep::Verify]
        );
        let agents = mac.host_agents();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].program_arguments, vec!["/opt/homebrew/bin/fast-ios", "daemon"]);
        assert!(c.log_file.parent().unwrap().is_dir());

        // Nothing to do the second time.
        let again = launchd::install(&c).await.unwrap();
        assert!(again.plan.unchanged);
        assert!(again.plan.steps.is_empty());

        // A changed configuration (a custom set) is rewritten and reloaded.
        let mut custom = c.clone();
        custom.device_set = Some("/tmp/set".into());
        let changed = launchd::install(&custom).await.unwrap();
        assert!(!changed.plan.unchanged && !changed.plan.replaces_legacy_helper);
        assert_eq!(mac.host_agents()[0].program_arguments.last().unwrap(), "/tmp/set");

        assert!(launchd::uninstall(&c).await.unwrap());
        assert!(mac.host_agents().is_empty());
        assert!(!c.plist_path().exists());
        assert!(!launchd::uninstall(&c).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_failed_bootstrap_removes_the_plist() {
    let mac = FakeMac::new();
    let c = config(&mac);
    mac.on(fios_fake::Matcher::launchctl("bootstrap")).always().fail(5, "Bootstrap failed: 5: Input/output error");
    mac.scope(async {
        let err = launchd::install(&c).await.unwrap_err();
        assert_eq!(err.code(), "launchctl_failed");
        assert!(err.to_string().contains("Input/output error"), "{err}");
        assert!(!c.plist_path().exists());
    })
    .await;
}
