# Draft Homebrew cask for the fast-ios menu bar app: the notarized DMG that
# `cargo xtask dmg` builds and the release workflow attaches to each tag.
# The app carries its own copy of the `fast-ios` command
# (Contents/MacOS/fast-ios); the formula (fast-ios.rb) installs the command
# alone.
#
# Before publishing:
#   1. Release v1.0.0 with a Developer ID signed and notarized DMG (the
#      release workflow does this when the signing secrets are set).
#   2. Set sha256 to the output of:
#        curl -sL https://github.com/aaryanporwal/fast-ios/releases/download/v1.0.0/fast-ios-1.0.0.dmg | shasum -a 256
#   3. Put this file in the tap repository homebrew-fast-ios (Casks/fast-ios-app.rb).
cask "fast-ios-app" do
  version "1.0.0"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"

  url "https://github.com/aaryanporwal/fast-ios/releases/download/v#{version}/fast-ios-#{version}.dmg"
  name "fast-ios"
  desc "Menu bar app for light iOS simulators"
  homepage "https://github.com/aaryanporwal/fast-ios"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :sequoia"

  app "fast-ios.app"

  # Quit the app before an upgrade or uninstall. Simulators made light and
  # the background helper are put back by `fast-ios uninstall`, which only
  # the user should run (docs/uninstall.md); the zap leaves them alone.
  uninstall quit: "dev.fast-ios.app"

  zap trash: [
    "~/Library/Application Support/fast-ios",
    "~/Library/Caches/fast-ios",
    "~/Library/Preferences/dev.fast-ios.app.plist",
  ]

  caveats <<~EOS
    Open fast-ios from Applications; it lives in the menu bar.
    For the `fast-ios` command too: brew install aaryanporwal/fast-ios/fast-ios
    (or link the copy inside the app:
      ln -s "#{appdir}/fast-ios.app/Contents/MacOS/fast-ios" "#{HOMEBREW_PREFIX}/bin/fast-ios")
  EOS
end
