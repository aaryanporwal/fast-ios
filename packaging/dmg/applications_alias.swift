// Makes a Finder alias to /Applications with a custom icon.
//   swift applications_alias.swift <alias path> <icon.icns>
// `cargo xtask dmg` runs it inside the mounted DMG, so the install window
// shows the crate instead of the plain folder.
import AppKit

let args = CommandLine.arguments
guard args.count == 3 else {
    FileHandle.standardError.write("usage: applications_alias.swift <alias path> <icon.icns>\n".data(using: .utf8)!)
    exit(64)
}
let alias = URL(fileURLWithPath: args[1])
do {
    let data = try URL(fileURLWithPath: "/Applications", isDirectory: true)
        .bookmarkData(options: .suitableForBookmarkFile, includingResourceValuesForKeys: nil, relativeTo: nil)
    try URL.writeBookmarkData(data, to: alias)
} catch {
    FileHandle.standardError.write("cannot write the alias: \(error)\n".data(using: .utf8)!)
    exit(1)
}
guard let icon = NSImage(contentsOfFile: args[2]),
      NSWorkspace.shared.setIcon(icon, forFile: alias.path, options: [])
else {
    FileHandle.standardError.write("cannot set the alias icon from \(args[2])\n".data(using: .utf8)!)
    exit(1)
}
