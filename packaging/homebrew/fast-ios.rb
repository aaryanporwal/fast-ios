# Draft Homebrew formula for the fast-ios command. Builds the CLI from source
# with Rust, on the user's Mac, so the command is not quarantined and macOS
# shows no "could not verify" warning. Xcode is not needed to build it (the
# command runs Xcode's simulator tools, so using it needs Xcode, as always).
#
# The menu bar app is a cask (fast-ios-app.rb): it installs the notarized
# DMG from the release into /Applications.
#
# Before publishing:
#   1. Tag v1.0.0 (the version in Cargo.toml [workspace.package]) and push the tag.
#   2. Replace OWNER below if the repository is not github.com/aaryanporwal/fast-ios.
#   3. Set sha256 to the output of:
#        curl -sL https://github.com/aaryanporwal/fast-ios/archive/refs/tags/v1.0.0.tar.gz | shasum -a 256
#   4. Put this file in a tap repository named homebrew-fast-ios (Formula/fast-ios.rb).
class FastIos < Formula
  desc "Light iOS simulators: one switch, and a simulator pool for agents"
  homepage "https://github.com/aaryanporwal/fast-ios"
  url "https://github.com/aaryanporwal/fast-ios/archive/refs/tags/v1.0.0.tar.gz"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  license "MIT"
  head "https://github.com/aaryanporwal/fast-ios.git", branch: "main"

  depends_on "rust" => :build
  depends_on macos: :sequoia

  def install
    # The build number the binary reports; the CLI reads it at compile time.
    ENV["FASTIOS_BUILD"] = "homebrew"
    system "cargo", "install", "--locked", *std_cargo_args(path: "crates/fios-cli")
  end

  # The menu bar app comes from the cask; say how to get it.
  def caveats
    <<~EOS
      This installs the `fast-ios` command. The menu bar app is a cask:
        brew install --cask aaryanporwal/fast-ios/fast-ios-app
    EOS
  end

  test do
    assert_match "fast-ios #{version}", shell_output("#{bin}/fast-ios --version")
    assert_match "light", shell_output("#{bin}/fast-ios help")
    assert_match "Off means:", shell_output("#{bin}/fast-ios catalog")
  end
end
