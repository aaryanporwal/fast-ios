//! `xcodebuild`: build, build-for-testing and test-without-building with
//! configurable delays, checking the destination simulator like Xcode does.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::spawner::{Out, Shared, command_udid};
use crate::world::ToolError;

fn value_after(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

pub(crate) async fn run(shared: &Arc<Shared>, args: Vec<String>) -> Out {
    if args.iter().any(|a| a == "-version") {
        return Out::ok("Xcode 27.0\nBuild version 27A5300e\n");
    }
    if args.iter().any(|a| a == "-showsdks") {
        return Out::ok(
            "iOS SDKs:\n\tiOS 27.0                      \t-sdk iphoneos27.0\n\niOS Simulator SDKs:\n\tSimulator - iOS 27.0          \t-sdk iphonesimulator27.0\n",
        );
    }
    let action = ["build-for-testing", "test-without-building", "build", "test", "clean"]
        .into_iter()
        .find(|a| args.iter().any(|x| x == a))
        .unwrap_or("build");
    let destination = value_after(&args, "-destination");
    let udid = destination.as_ref().and_then(|d| command_udid(std::slice::from_ref(d)));

    // Xcode checks the destination before it builds.
    if let Some(u) = &udid
        && let Err(e) = check_destination(shared, u)
    {
        return e.into();
    }
    let delay: Duration = {
        let w = shared.lock();
        match action {
            "build-for-testing" => w.timings.build_for_testing,
            "test-without-building" => w.timings.test_without_building,
            "test" => w.timings.build_for_testing + w.timings.test_without_building,
            "clean" => Duration::ZERO,
            _ => w.timings.build,
        }
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    if matches!(action, "test-without-building" | "test") {
        // The destination must still exist when the tests start; Xcode
        // boots it when it is stopped.
        if let Some(u) = &udid {
            if let Err(e) = check_destination(shared, u) {
                return Out::status(65, "** TEST EXECUTE FAILED **\n", e.stderr);
            }
            let mut w = shared.lock();
            if let Some(set) = w.find(u)
                && w.device(&set, u).is_some_and(|d| !d.is_booted())
            {
                let _ = w.boot(&set, u);
            }
        }
    }
    if action == "build-for-testing"
        && let Some(dd) = value_after(&args, "-derivedDataPath")
    {
        let products = PathBuf::from(dd).join("Build/Products");
        let _ = std::fs::create_dir_all(products.join("Debug-iphonesimulator"));
        let _ = std::fs::write(products.join("Runner_iphonesimulator27.0-arm64.xctestrun"), XCTESTRUN);
    }
    let banner = match action {
        "build-for-testing" => "** TEST BUILD SUCCEEDED **",
        "test-without-building" => "** TEST EXECUTE SUCCEEDED **",
        "test" => "** TEST SUCCEEDED **",
        "clean" => "** CLEAN SUCCEEDED **",
        _ => "** BUILD SUCCEEDED **",
    };
    Out::ok(format!(
        "Command line invocation:\n    /Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild {}\n\n{banner}\n\n",
        args.join(" ")
    ))
}

fn check_destination(shared: &Shared, udid: &str) -> Result<(), ToolError> {
    let w = shared.lock();
    if w.find(udid).is_none() {
        return Err(ToolError::new(
            70,
            format!(
                "xcodebuild: error: Unable to find a destination matching the provided destination specifier:\n\t\t{{ id:{udid} }}"
            ),
        ));
    }
    Ok(())
}

const XCTESTRUN: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>__xctestrun_metadata__</key>
	<dict>
		<key>FormatVersion</key>
		<integer>1</integer>
	</dict>
</dict>
</plist>
"#;
