# The README demo, recorded with vhs (github.com/charmbracelet/vhs).
#   docs/demo/prepare.sh && vhs docs/demo/demo.tape && docs/demo/teardown.sh
# One idea: a full simulator, `fast-ios on`, the same simulator light.
# Everything runs the real fast-ios against simulators in /tmp/demo/sims.
# `fast-ios on` makes the running simulator light in place, with no restart.
# Hidden, and said in the README caption: the shell set-up and 60 s while
# its memory settles. Nothing else is cut or sped up.

# The raw recording; docs/demo/caption-video.sh adds the captions and makes
# the GIF, MP4, WebM, poster and subtitles track from it.
Output docs/demo/raw/demo-raw.mp4

Set Shell "bash"
Set FontSize 28
Set Width 1900
Set Height 860
Set Padding 36
Set Theme "Catppuccin Mocha"
Set TypingSpeed 70ms
Set WaitPattern /\$\s*$/
Set WaitTimeout 4m

Hide
Type "export PS1='$ ' PATH=/tmp/demo/bin:$PATH FASTIOS_DEVICE_SET=/tmp/demo/sims FASTIOS_STATE_DIR=/tmp/demo/state FASTIOS_AGENT_LABEL=dev.fast-ios.demo BASH_SILENCE_DEPRECATION_WARNING=1 && cd /tmp/demo && clear"
Enter
Wait
Show

# 1. A full simulator and its memory.
Sleep 500ms
Type "fast-ios"
Sleep 300ms
Enter
Wait
Sleep 6s
Ctrl+L

# 2. Turn fast-ios on.
Type "fast-ios on"
Sleep 300ms
Enter
Wait
Sleep 6s

# 3. Off screen: let memory settle (no restart), then the same simulator.
Hide
Type "sleep 60 && clear"
Enter
Wait
Show
Type "fast-ios"
Sleep 300ms
Enter
Wait
Sleep 9s
