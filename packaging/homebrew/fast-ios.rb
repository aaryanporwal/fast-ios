# Draft Homebrew formula for fast-ios. Builds from source with cargo, on the
# user's Mac, so neither the command nor the menu-bar app is quarantined and
# macOS shows no "could not verify" warning. It installs the `fast-ios`
# command and the menu-bar app at #{prefix}/fast-ios.app, the layout
# `cargo xtask bundle` makes (crates/fios-ops/src/homebrew_app.rs and
# self_update.rs look for the app there).
#
# Before publishing:
#   1. Tag v1.0.1 (the version in Cargo.toml [workspace.package]) and push the tag.
#   2. Replace OWNER below if the repository is not github.com/aaryanporwal/fast-ios.
#   3. Set sha256 to the output of:
#        curl -sL https://github.com/aaryanporwal/fast-ios/archive/refs/tags/v1.0.1.tar.gz | shasum -a 256
#   4. Put this file in a tap repository named homebrew-fast-ios (Formula/fast-ios.rb).
class FastIos < Formula
  desc "Light iOS simulators: one switch, and a simulator pool for agents"
  homepage "https://github.com/aaryanporwal/fast-ios"
  url "https://github.com/aaryanporwal/fast-ios/archive/refs/tags/v1.0.1.tar.gz"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  license "PolyForm-Noncommercial-1.0.0"
  head "https://github.com/aaryanporwal/fast-ios.git", branch: "main"

  # The menu-bar app (GPUI) needs Rust 1.100 or newer, and its build compiles
  # Metal shaders with `xcrun metal`, which comes with full Xcode only.
  depends_on "rust" => :build
  depends_on xcode: :build
  depends_on macos: :sequoia

  def install
    # Both products in one cargo run, for this Mac's architecture only.
    system "cargo", "build", "--release", "--locked", "-p", "fios-cli", "-p", "fios-bar"

    # Menu-bar app: the same layout as `cargo xtask bundle` (xtask/src/bundle.rs).
    # Copy the command into it before bin.install, which moves the file.
    app = prefix/"fast-ios.app/Contents"
    (app/"MacOS").mkpath
    (app/"Resources").mkpath
    cp "target/release/FastIOSBar", app/"MacOS/FastIOSBar"
    cp "target/release/fast-ios", app/"MacOS/fast-ios"
    cp %w[packaging/app/AppIcon.icns packaging/app/MenuBarIcon.png packaging/app/MenuBarIcon@2x.png
          THIRD_PARTY_NOTICES.md THIRD_PARTY_SIMSLIM_LICENSE LICENSE], app/"Resources"
    (app/"Info.plist").write <<~PLIST
      <?xml version="1.0" encoding="UTF-8"?>
      <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
      <plist version="1.0">
      <dict>
        <key>CFBundleDevelopmentRegion</key><string>en</string>
        <key>CFBundleDisplayName</key><string>fast-ios</string>
        <key>CFBundleExecutable</key><string>FastIOSBar</string>
        <key>CFBundleIconFile</key><string>AppIcon</string>
        <key>CFBundleIdentifier</key><string>dev.fast-ios.app</string>
        <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
        <key>CFBundleName</key><string>fast-ios</string>
        <key>CFBundlePackageType</key><string>APPL</string>
        <key>CFBundleShortVersionString</key><string>#{version}</string>
        <key>CFBundleVersion</key><string>#{version}</string>
        <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
        <key>LSMinimumSystemVersion</key><string>15.0</string>
        <key>LSUIElement</key><true/>
        <key>NSHumanReadableCopyright</key><string>Copyright Aaryan Porwal. PolyForm Noncommercial 1.0.0. Tiger from page-mascot by Kamran Ahmed (MIT).</string>
      </dict>
      </plist>
    PLIST
    system "codesign", "--force", "--sign", "-", app/"MacOS/fast-ios"
    system "codesign", "--force", "--sign", "-", prefix/"fast-ios.app"

    bin.install "target/release/fast-ios"
  end

  # Homebrew cannot put an app in /Applications or open it, so a formula's
  # app stays in its prefix until the user opens it. Say so first and give
  # the one command; `fast-ios` repeats it while the app is not running.
  def caveats
    <<~EOS
      The menu-bar app is NOT in your Applications folder and is not open yet.
      Open it once (it then offers to open at login):
        open #{opt_prefix}/fast-ios.app

      To find it in Spotlight and Launchpad, add an alias to Applications
      (it points at the opt path, so it survives `brew upgrade`):
        osascript -e 'tell application "Finder" to make alias file to POSIX file "#{opt_prefix}/fast-ios.app" at POSIX file "/Applications"'

      Like it? Star https://github.com/aaryanporwal/fast-ios
      or sponsor https://github.com/sponsors/aaryanporwal
    EOS
  end

  test do
    assert_match "fast-ios #{version}", shell_output("#{bin}/fast-ios --version")
    assert_match "light iOS simulators", shell_output("#{bin}/fast-ios help")
    assert_match "Off means:", shell_output("#{bin}/fast-ios catalog")
    assert_path_exists prefix/"fast-ios.app/Contents/MacOS/FastIOSBar"
  end
end
