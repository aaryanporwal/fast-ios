# Draft Homebrew formula for fast-ios. Builds from source with SwiftPM, on the
# user's Mac, so neither the command nor the menu-bar app is quarantined and
# macOS shows no "could not verify" warning (tested 16 Nov 2026 on macOS
# 27.0.1; see docs/launch/checklist.md).
#
# Before publishing (see docs/launch/checklist.md):
#   1. Tag v0.4.2 (the version in scripts/version.sh) and push the tag.
#   2. Replace OWNER below if the repository is not github.com/aaryanporwal/fast-ios.
#   3. Set sha256 to the output of:
#        curl -sL https://github.com/aaryanporwal/fast-ios/archive/refs/tags/v0.4.2.tar.gz | shasum -a 256
#   4. Put this file in a tap repository named homebrew-fast-ios (Formula/fast-ios.rb).
class FastIos < Formula
  desc "Light iOS simulators: one switch, and a simulator pool for agents"
  homepage "https://github.com/aaryanporwal/fast-ios"
  url "https://github.com/aaryanporwal/fast-ios/archive/refs/tags/v0.4.2.tar.gz"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  license "MIT"
  head "https://github.com/aaryanporwal/fast-ios.git", branch: "main"

  # Swift 6.3 is the minimum (Package.swift); Xcode 26.6 is the oldest tested.
  depends_on xcode: ["26.6", :build]
  depends_on macos: :sequoia

  def install
    # Homebrew's build sandbox cannot nest SwiftPM's own sandbox.
    system "swift", "build", "--disable-sandbox", "-c", "release"
    bin_path = Utils.safe_popen_read("swift", "build", "--disable-sandbox", "-c", "release", "--show-bin-path").chomp

    # Menu-bar app: the same layout as scripts/bundle-app.sh, for this Mac's
    # architecture only. Copy the tool into it before bin.install, which moves
    # the file.
    app = prefix/"fast-ios.app/Contents"
    (app/"MacOS").mkpath
    (app/"Resources").mkpath
    cp "#{bin_path}/FastIOSBar", app/"MacOS/FastIOSBar"
    cp "#{bin_path}/fast-ios", app/"MacOS/fast-ios"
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
        <key>NSHumanReadableCopyright</key><string>MIT licence. Tiger from page-mascot by Kamran Ahmed (MIT).</string>
      </dict>
      </plist>
    PLIST
    system "codesign", "--force", "--sign", "-", app/"MacOS/fast-ios"
    system "codesign", "--force", "--sign", "-", prefix/"fast-ios.app"

    bin.install "#{bin_path}/fast-ios"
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
    EOS
  end

  test do
    assert_match "light iOS simulators", shell_output("#{bin}/fast-ios help")
    assert_match "Off means:", shell_output("#{bin}/fast-ios catalog")
  end
end
