# dmgbuild settings for the fast-ios DMG window. Only make_layout.sh uses
# this, to write the committed DS_Store; `cargo xtask dmg` builds the real
# DMG and copies that DS_Store in. Keep the numbers in step with
# art/draw_scene.py (W, H, ICON, APP, APPS).

volume_name = "fast-ios"
format = "UDRO"
files = [defines["app"]]  # noqa: F821 (dmgbuild provides `defines`)
symlinks = {"Applications": "/Applications"}
background = defines["background"]  # noqa: F821

# Content is 800x560 pt; the title bar adds TITLE_BAR on top.
TITLE_BAR = int(defines.get("title_bar", "32"))  # noqa: F821
window_rect = ((200, 120), (800, 560 + TITLE_BAR))
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
default_view = "icon-view"
show_icon_preview = False
arrange_by = None
icon_size = 128
text_size = 13
label_pos = "bottom"
icon_locations = {
    "fast-ios.app": (178, 330),
    "Applications": (612, 352),
}
