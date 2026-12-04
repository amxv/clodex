import AppKit
import Darwin
import Foundation
import ServiceManagement

// `clodex` runs this when a new claude.ai or Gemini conversation makes its first tool
// call: copy its focused Liveboard link (read from stdin) and show a toast.
if let copyIndex = CommandLine.arguments.firstIndex(of: "--copy-liveboard-link") {
    let tail = CommandLine.arguments.suffix(from: copyIndex + 1)
    guard let agentFlag = tail.firstIndex(of: "--agent"),
          tail.index(after: agentFlag) < tail.endIndex
    else {
        fputs("missing --agent for the Liveboard link copy\n", stderr)
        exit(2)
    }
    do {
        try copyFocusedLiveboardLinkAndShowHUD(agentID: tail[tail.index(after: agentFlag)])
        exit(0)
    } catch {
        fputs("failed to copy the Liveboard link: \(error)\n", stderr)
        exit(1)
    }
}

if CommandLine.arguments.contains("--register-login-item") {
    do {
        try setLaunchAtLogin(true)
        print("enabled")
        exit(0)
    } catch {
        fputs("failed to enable the clodex menu bar at login: \(error)\n", stderr)
        exit(1)
    }
}

if CommandLine.arguments.contains("--login-item-status") {
    print(SMAppService.mainApp.status == .enabled ? "enabled" : "disabled")
    exit(0)
}

if CommandLine.arguments.contains("--unregister-login-item") {
    do {
        try setLaunchAtLogin(false)
        print("disabled")
        exit(0)
    } catch {
        fputs("failed to disable the clodex menu bar at login: \(error)\n", stderr)
        exit(1)
    }
}

private let singleInstanceLock = SingleInstanceLock()
if singleInstanceLock == nil {
    exit(0)
}

private let app = NSApplication.shared
private let delegate = AppDelegate(clodex: Clodex(executable: locateClodex()))
app.setActivationPolicy(.accessory)
app.delegate = delegate
app.run()
