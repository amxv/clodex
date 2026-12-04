import AppKit
import Foundation

/// The clodex menu bar: start/stop (optionally with a TTL), the Liveboard,
/// and login settings. Every action runs the `clodex` CLI.
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private let clodex: Clodex
    private let menu = NSMenu()
    private var statusItem: NSStatusItem!
    private var status = RuntimeStatus.unknown
    private var preferences: LoginPreferences?
    private var commandInFlight = false
    private var pollTimer: Timer?
    private var statusRefreshInFlight = false
    private var updateTimer: Timer?
    private var updateInFlight = false
    /// Warnings shown under the status line (from `clodex status --json`).
    private var noticeItems: [NSMenuItem] = []

    /// Status refresh cadence while the menu is closed and while it is open.
    private static let idlePollInterval: TimeInterval = 15
    private static let openPollInterval: TimeInterval = 2

    private static let ttlChoices: [(title: String, ttl: String, symbol: String)] = [
        ("1 Hour", "1h", "clock"), ("4 Hours", "4h", "clock"), ("8 Hours", "8h", "clock"),
        ("1 Day", "1d", "calendar"),
    ]

    private lazy var statusLine = infoItem("clodex is stopped", symbol: "circle")
    private lazy var startItem = menuItem("Start clodex", action: #selector(start), symbol: "play.fill")
    private lazy var startWithTTLItem: NSMenuItem = {
        let item = NSMenuItem(title: "Start with Time Limit", action: nil, keyEquivalent: "")
        setSymbol("timer", on: item)
        let submenu = NSMenu()
        submenu.autoenablesItems = false
        for (index, choice) in Self.ttlChoices.enumerated() {
            let entry = menuItem(choice.title, action: #selector(startWithTTL(_:)), symbol: choice.symbol)
            entry.tag = index
            submenu.addItem(entry)
        }
        item.submenu = submenu
        return item
    }()
    private lazy var stopItem = menuItem("Stop clodex", action: #selector(stop), symbol: "stop.fill")
    private lazy var liveboardItem = menuItem(
        "Open Liveboard", action: #selector(openLiveboard), symbol: "arrow.up.forward.app"
    )
    private lazy var copyLiveboardItem = menuItem(
        "Copy Liveboard Link", action: #selector(copyLiveboardLink), symbol: "doc.on.doc"
    )
    private lazy var startFolderItem = infoItem("Start Folder: ~", symbol: "folder")
    private lazy var changeFolderItem = menuItem(
        "Change Start Folder…", action: #selector(changeStartFolder), symbol: "folder.badge.gearshape"
    )
    private lazy var portItem = menuItem(
        "Change Liveboard Port…", action: #selector(changeLiveboardPort), symbol: "network"
    )
    private lazy var launchAtLoginItem = menuItem(
        "Launch Menu Bar at Login", action: #selector(toggleLaunchAtLogin), symbol: "menubar.rectangle"
    )
    private lazy var launchTunnelAtLoginItem = menuItem(
        "Start clodex at Login", action: #selector(toggleLaunchTunnelAtLogin), symbol: "play.circle"
    )
    private lazy var connectorItem = menuItem(
        "Copy Connector URL", action: #selector(copyConnectorURL), symbol: "link"
    )
    private lazy var pairItem = menuItem(
        "Connect claude.ai or Gemini…", action: #selector(showPairingCode), symbol: "person.badge.key"
    )
    private lazy var automaticUpdatesItem = menuItem(
        "Automatic Updates (Daily)", action: #selector(toggleAutomaticUpdates), symbol: "arrow.triangle.2.circlepath"
    )
    private lazy var checkUpdatesItem = menuItem(
        "Check for Updates…", action: #selector(checkForUpdates), symbol: "arrow.down.circle"
    )
    private static let appVersion =
        Bundle.main.object(forInfoDictionaryKey: "ClodexVersion") as? String ?? "unknown"
    private lazy var versionItem = infoItem("clodex v\(Self.appVersion)", symbol: "info.circle")
    private lazy var quitItem = menuItem("Quit Menu Bar", action: #selector(quit), symbol: "power")

    init(clodex: Clodex) {
        self.clodex = clodex
        super.init()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        if let button = statusItem.button {
            button.title = "C"
            button.font = NSFont.systemFont(ofSize: NSFont.systemFontSize, weight: .semibold)
            // No hover tooltip; VoiceOver still announces the item as clodex.
            button.setAccessibilityLabel("clodex")
        }
        menu.delegate = self
        menu.autoenablesItems = false
        menu.addItem(statusLine)
        menu.addItem(.separator())
        menu.addItem(startItem)
        menu.addItem(startWithTTLItem)
        menu.addItem(stopItem)
        menu.addItem(liveboardItem)
        menu.addItem(copyLiveboardItem)
        menu.addItem(.separator())
        let configure = NSMenu(title: "Configure")
        configure.autoenablesItems = false
        configure.addItem(startFolderItem)
        configure.addItem(changeFolderItem)
        configure.addItem(portItem)
        configure.addItem(.separator())
        configure.addItem(launchAtLoginItem)
        configure.addItem(launchTunnelAtLoginItem)
        configure.addItem(.separator())
        configure.addItem(pairItem)
        configure.addItem(connectorItem)
        configure.addItem(.separator())
        configure.addItem(automaticUpdatesItem)
        configure.addItem(checkUpdatesItem)
        configure.addItem(versionItem)
        let configureItem = NSMenuItem(title: "Configure", action: nil, keyEquivalent: "")
        setSymbol("gearshape", on: configureItem)
        configureItem.submenu = configure
        menu.addItem(configureItem)
        menu.addItem(.separator())
        menu.addItem(quitItem)
        statusItem.menu = menu

        refreshPreferences()
        refreshStatusAsync()
        if let prefs = preferences, prefs.launch_tunnel_at_login, let folder = validStartFolder {
            // Opt-in: start clodex when the menu bar app launches at login.
            DispatchQueue.global(qos: .utility).async { [weak self] in
                guard let self, !self.clodex.status().running else { return }
                DispatchQueue.main.async { self.beginStart(folder: folder, ttl: nil, showFailure: false) }
            }
        }
        schedulePolling(every: Self.idlePollInterval)
        // While clodex is stopped nothing else checks for updates; a running
        // clodex schedules its own. `--background` returns at once and only
        // starts a detached update when one is due (at most daily).
        let timer = Timer(timeInterval: 15 * 60, repeats: true) { [weak self] _ in
            self?.runBackgroundUpdate()
        }
        RunLoop.main.add(timer, forMode: .common)
        updateTimer = timer
        DispatchQueue.main.asyncAfter(deadline: .now() + 60) { [weak self] in
            self?.runBackgroundUpdate()
        }
    }

    private func runBackgroundUpdate() {
        guard preferences?.automatic_updates != false, !updateInFlight else { return }
        clodex.runAsync(["update", "--background"]) { result in
            if !result.succeeded { NSLog("clodex update --background: %@", result.output) }
        }
    }

    func menuWillOpen(_ menu: NSMenu) {
        guard menu === self.menu else { return }
        copyLiveboardItem.title = "Copy Liveboard Link"
        refreshPreferences()
        launchAtLoginItem.state = launchAtLoginEnabled() ? .on : .off
        if !commandInFlight {
            apply(clodex.status())
        }
        // Starts, stops and TTL expiry can happen from the CLI while the menu is open.
        schedulePolling(every: Self.openPollInterval)
    }

    func menuDidClose(_ menu: NSMenu) {
        guard menu === self.menu else { return }
        schedulePolling(every: Self.idlePollInterval)
    }

    /// Poll in the common run loop modes so the timer also fires while the menu is tracking.
    private func schedulePolling(every interval: TimeInterval) {
        pollTimer?.invalidate()
        let timer = Timer(timeInterval: interval, repeats: true) { [weak self] _ in
            self?.refreshStatusAsync()
        }
        RunLoop.main.add(timer, forMode: .common)
        pollTimer = timer
    }

    // MARK: - Status

    private func refreshStatusAsync() {
        guard !commandInFlight, !statusRefreshInFlight else { return }
        statusRefreshInFlight = true
        let clodex = self.clodex
        DispatchQueue.global(qos: .utility).async { [weak self] in
            let status = clodex.status()
            DispatchQueue.main.async {
                guard let self else { return }
                self.statusRefreshInFlight = false
                guard !self.commandInFlight else { return }
                self.apply(status)
            }
        }
    }

    private func apply(_ status: RuntimeStatus) {
        self.status = status
        statusItem.button?.appearsDisabled = !status.running
        if !status.configured {
            statusLine.title = "Not set up: run `clodex setup`"
            setSymbol("exclamationmark.triangle", on: statusLine, description: "Not set up")
        } else if status.running {
            var parts = ["clodex is running"]
            if let relay = status.relayState, relay != "connected" { parts.append("relay \(relay)") }
            if let left = status.ttlRemaining { parts.append("stops in \(left)") }
            if status.backgroundTasks > 0 {
                parts.append("\(status.backgroundTasks) background task\(status.backgroundTasks == 1 ? "" : "s")")
            }
            statusLine.title = parts.joined(separator: " · ")
            setSymbol(status.relayState == "connected" ? "circle.fill" : "circle.dotted",
                      on: statusLine, description: "Running")
        } else {
            statusLine.title = "clodex is stopped"
            setSymbol("circle", on: statusLine, description: "Stopped")
        }
        let canStart = status.configured && !status.running && validStartFolder != nil
        // Show either the start items or Stop, never both.
        startItem.isHidden = status.running
        startWithTTLItem.isHidden = status.running
        stopItem.isHidden = !status.running
        startItem.isEnabled = canStart
        startWithTTLItem.isEnabled = canStart
        stopItem.isEnabled = status.running
        liveboardItem.isEnabled = status.running
        copyLiveboardItem.isEnabled = status.running
        connectorItem.isEnabled = status.connectorURL != nil
        pairItem.isEnabled = status.configured
        statusLine.toolTip = status.running ? status.startDir.map { "Started in \(displayPath($0))" } : nil
        for item in noticeItems { menu.removeItem(item) }
        noticeItems = status.notices.map { notice in
            let item = infoItem(notice, symbol: "exclamationmark.triangle")
            item.toolTip = notice
            return item
        }
        for (offset, item) in noticeItems.enumerated() {
            menu.insertItem(item, at: menu.index(of: statusLine) + 1 + offset)
        }
        if !updateInFlight {
            versionItem.title = status.availableVersion.map {
                "clodex v\(Self.appVersion) (v\($0) available)"
            } ?? "clodex v\(Self.appVersion)"
        }
    }

    private func busy(_ title: String) {
        commandInFlight = true
        statusLine.title = title
        for item in [startItem, startWithTTLItem, stopItem, liveboardItem, copyLiveboardItem] {
            item.isEnabled = false
        }
    }

    // MARK: - Preferences

    private func refreshPreferences() {
        preferences = clodex.loginPreferences()
        let folder = configuredStartFolder
        let unavailable = validStartFolder == nil ? " (Unavailable)" : ""
        startFolderItem.title = "Start Folder: \(displayPath(folder))\(unavailable)"
        launchTunnelAtLoginItem.state = preferences?.launch_tunnel_at_login == true ? .on : .off
        automaticUpdatesItem.state = preferences?.automatic_updates != false ? .on : .off
    }

    private var configuredStartFolder: String {
        preferences?.start_folder ?? FileManager.default.homeDirectoryForCurrentUser.path
    }

    private var validStartFolder: String? {
        var isDirectory = ObjCBool(false)
        let path = configuredStartFolder
        guard FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory),
              isDirectory.boolValue
        else { return nil }
        return path
    }

    private var menuBarExecutable: URL {
        Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/clodex-menubar")
    }

    private func launchAtLoginEnabled() -> Bool {
        let helper = Clodex(executable: menuBarExecutable)
        return helper.run(["--login-item-status"]).trimmed == "enabled"
    }

    // MARK: - Actions

    @objc private func start() {
        guard let folder = validStartFolder else {
            showError("Start folder unavailable", detail: "Choose an existing start folder in Configure.")
            return
        }
        beginStart(folder: folder, ttl: nil, showFailure: true)
    }

    @objc private func startWithTTL(_ sender: NSMenuItem) {
        guard let folder = validStartFolder else {
            showError("Start folder unavailable", detail: "Choose an existing start folder in Configure.")
            return
        }
        beginStart(folder: folder, ttl: Self.ttlChoices[sender.tag].ttl, showFailure: true)
    }

    private func beginStart(folder: String, ttl: String?, showFailure: Bool) {
        busy("Starting clodex…")
        var arguments = ["start", folder]
        if let ttl { arguments += ["--ttl", ttl] }
        clodex.runAsync(arguments, loginEnvironment: true) { [weak self] result in
            guard let self else { return }
            self.commandInFlight = false
            if !result.succeeded {
                if showFailure {
                    self.showError("Could not start clodex", detail: result.trimmed)
                } else {
                    NSLog("clodex login start failed: %@", result.output)
                }
            }
            self.apply(self.clodex.status())
        }
    }

    @objc private func stop() {
        busy("Stopping clodex…")
        clodex.runAsync(["stop"]) { [weak self] result in
            guard let self else { return }
            self.commandInFlight = false
            if !result.succeeded {
                self.showError("Could not stop clodex", detail: result.trimmed)
            }
            self.apply(self.clodex.status())
        }
    }

    @objc private func openLiveboard() {
        clodex.runAsync(["watch"]) { [weak self] result in
            if !result.succeeded {
                self?.showError("Could not open the Liveboard", detail: result.trimmed)
            }
        }
    }

    @objc private func copyLiveboardLink() {
        clodex.runAsync(["watch", "--print"]) { [weak self] result in
            guard let self else { return }
            let url = result.output
                .split(whereSeparator: \.isNewline)
                .map(String.init)
                .first { $0.hasPrefix("http://127.0.0.1:") }
            guard result.succeeded, let url else {
                self.showError("Could not copy the Liveboard link", detail: result.trimmed)
                return
            }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(url, forType: .string)
            self.copyLiveboardItem.title = "Copied Liveboard Link"
        }
    }

    @objc private func copyConnectorURL() {
        guard let url = status.connectorURL ?? clodex.status().connectorURL else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(url, forType: .string)
    }

    /// A one-time code to type into the Connect page claude.ai or Gemini opens (works while clodex is stopped too).
    @objc private func showPairingCode() {
        clodex.runAsync(["pair", "--json"]) { [weak self] result in
            guard let self else { return }
            guard result.succeeded, let data = result.output.data(using: .utf8),
                  let pairing = try? JSONDecoder().decode(PairingCode.self, from: data)
            else {
                self.showError("Could not get a pairing code", detail: result.trimmed)
                return
            }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(pairing.code, forType: .string)
            NSApp.activate(ignoringOtherApps: true)
            let alert = NSAlert()
            alert.messageText = "Pairing code: \(pairing.code)"
            alert.informativeText = "Copied to the clipboard. Connect the clodex connector (\(pairing.connector_url)) in claude.ai (Settings > Connectors) or in Gemini (Settings > Connected Apps), and enter this code on the page that opens. It works once, within \(pairing.expires_in / 60) minutes."
            alert.addButton(withTitle: "Open claude.ai Connectors")
            alert.addButton(withTitle: "Open Gemini Connected Apps")
            alert.addButton(withTitle: "Done")
            let choice = alert.runModal()
            let page = choice == .alertFirstButtonReturn ? "https://claude.ai/settings/connectors"
                : choice == .alertSecondButtonReturn ? "https://gemini.google.com/apps" : nil
            if let page, let url = URL(string: page) {
                NSWorkspace.shared.open(url)
            }
        }
    }

    @objc private func changeStartFolder() {
        let panel = NSOpenPanel()
        panel.title = "Choose the folder clodex starts in"
        panel.prompt = "Choose"
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        panel.directoryURL = URL(fileURLWithPath: validStartFolder ?? NSHomeDirectory(), isDirectory: true)
        NSApp.activate(ignoringOtherApps: true)
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let path = url.standardizedFileURL.resolvingSymlinksInPath().path
        let result = clodex.run(["autostart", "folder", path])
        if !result.succeeded {
            showError("Could not save the start folder", detail: result.trimmed)
        }
        refreshPreferences()
        apply(clodex.status())
    }

    @objc private func toggleLaunchAtLogin() {
        let enabled = launchAtLoginEnabled()
        if enabled, preferences?.launch_tunnel_at_login == true {
            // Starting clodex at login needs the menu bar app at login.
            _ = clodex.run(["autostart", "disable"])
        }
        let helper = Clodex(executable: menuBarExecutable)
        let result = helper.run([enabled ? "--unregister-login-item" : "--register-login-item"])
        if !result.succeeded {
            showError("Launch at Login could not be changed", detail: result.trimmed)
        }
        refreshPreferences()
        launchAtLoginItem.state = launchAtLoginEnabled() ? .on : .off
    }

    @objc private func toggleLaunchTunnelAtLogin() {
        if preferences?.launch_tunnel_at_login == true {
            let result = clodex.run(["autostart", "disable"])
            if !result.succeeded { showError("Could not change Start clodex at Login", detail: result.trimmed) }
        } else {
            guard let folder = validStartFolder else {
                showError("Start folder unavailable", detail: "Choose an existing start folder first.")
                return
            }
            let alert = NSAlert()
            alert.messageText = "Start clodex at login?"
            alert.informativeText = "When you log in, clodex will start in \(displayPath(folder)) and claude.ai and Gemini can reach this computer until you stop it. clodex is a trusted-host tool, not a sandbox."
            alert.addButton(withTitle: "Start at Login")
            alert.addButton(withTitle: "Cancel")
            NSApp.activate(ignoringOtherApps: true)
            guard alert.runModal() == .alertFirstButtonReturn else { return }
            let result = clodex.run(["autostart", "enable", folder])
            if !result.succeeded {
                showError("Could not change Start clodex at Login", detail: result.trimmed)
            } else if !launchAtLoginEnabled() {
                _ = Clodex(executable: menuBarExecutable).run(["--register-login-item"])
            }
        }
        refreshPreferences()
        launchAtLoginItem.state = launchAtLoginEnabled() ? .on : .off
    }

    @objc private func changeLiveboardPort() {
        let current = clodex.run(["liveboard-port"]).trimmed
        let alert = NSAlert()
        alert.messageText = "Liveboard port"
        alert.informativeText = "The Liveboard opens at http://127.0.0.1:<port>/ on this computer. A new port applies the next time clodex starts."
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 120, height: 24))
        field.stringValue = current
        alert.accessoryView = field
        alert.addButton(withTitle: "Save")
        alert.addButton(withTitle: "Cancel")
        NSApp.activate(ignoringOtherApps: true)
        alert.window.initialFirstResponder = field
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        let port = field.stringValue.trimmingCharacters(in: .whitespaces)
        guard let value = UInt16(port), value > 0 else {
            showError("Invalid port", detail: "Enter a number from 1 to 65535.")
            return
        }
        let result = clodex.run(["liveboard-port", String(value)])
        if !result.succeeded {
            showError("Could not change the Liveboard port", detail: result.trimmed)
        }
    }

    @objc private func toggleAutomaticUpdates() {
        let on = preferences?.automatic_updates != false
        let result = clodex.run(["update", "--auto", on ? "off" : "on"])
        if !result.succeeded {
            showError("Could not change automatic updates", detail: result.trimmed)
        }
        refreshPreferences()
        if !on { runBackgroundUpdate() }
    }

    @objc private func checkForUpdates() {
        guard !updateInFlight else { return }
        updateInFlight = true
        checkUpdatesItem.isEnabled = false
        versionItem.title = "Checking for updates…"
        clodex.runAsync(["update", "--check", "--json"]) { [weak self] result in
            guard let self else { return }
            self.updateInFlight = false
            self.checkUpdatesItem.isEnabled = true
            self.apply(self.clodex.status())
            guard result.succeeded, let data = result.output.data(using: .utf8),
                  let check = try? JSONDecoder().decode(UpdateCheck.self, from: data)
            else {
                self.showError("Could not check for updates", detail: result.trimmed)
                return
            }
            NSApp.activate(ignoringOtherApps: true)
            let alert = NSAlert()
            guard check.update_available else {
                alert.messageText = "clodex v\(check.current_version) is up to date"
                alert.addButton(withTitle: "OK")
                alert.runModal()
                return
            }
            alert.messageText = "clodex v\(check.latest_version) is available"
            alert.informativeText = self.status.running
                ? "Update Now restarts clodex in the same folder with the same time left, if no command or tool call is running. Otherwise clodex updates itself once it has been idle for a while."
                : "clodex stays stopped after the update."
            alert.addButton(withTitle: "Update Now")
            alert.addButton(withTitle: "Later")
            guard alert.runModal() == .alertFirstButtonReturn else { return }
            self.updateNow()
        }
    }

    private func updateNow() {
        updateInFlight = true
        checkUpdatesItem.isEnabled = false
        versionItem.title = "Updating clodex…"
        // The update may start clodex again, so give it the same login
        // environment as Start.
        clodex.runAsync(["update"], loginEnvironment: true) { [weak self] result in
            guard let self else { return }
            self.updateInFlight = false
            self.checkUpdatesItem.isEnabled = true
            self.apply(self.clodex.status())
            if !result.succeeded {
                self.showError("Could not update clodex", detail: result.trimmed)
            }
            // A successful update replaces and reopens this app.
        }
    }

    @objc private func quit() {
        NSApp.terminate(nil)
    }

    // MARK: - Helpers

    private func menuItem(_ title: String, action: Selector, symbol name: String? = nil) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
        item.target = self
        if let name { setSymbol(name, on: item) }
        return item
    }

    private func infoItem(_ title: String, symbol name: String? = nil) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        item.isEnabled = false
        if let name { setSymbol(name, on: item) }
        return item
    }

    /// Give a menu item an SF Symbol icon that stays visible on every macOS.
    ///
    /// macOS 27 hides menu item symbol images by default unless the item sets
    /// `NSMenuItem.preferredImageVisibility` to `.visible`. That property is
    /// macOS 27 SDK API, so it is set through the Objective-C runtime here; on
    /// earlier macOS versions the property does not exist and icons show anyway.
    private func setSymbol(_ name: String, on item: NSMenuItem, description: String? = nil) {
        let image = NSImage(systemSymbolName: name, accessibilityDescription: description ?? item.title)
        image?.isTemplate = true
        item.image = image
        if item.responds(to: NSSelectorFromString("setPreferredImageVisibility:")) {
            item.setValue(Self.imageVisibilityVisible, forKey: "preferredImageVisibility")
        }
    }

    /// `NSMenuItem.ImageVisibility.visible` (`automatic` is 0, `hidden` is 2).
    private static let imageVisibilityVisible = 1

    private func displayPath(_ path: String) -> String {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        if path == home { return "~" }
        if path.hasPrefix(home + "/") { return "~/" + path.dropFirst(home.count + 1) }
        return path
    }

    private func showError(_ title: String, detail: String) {
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = title
        alert.informativeText = detail.isEmpty ? "clodex reported an error." : detail
        alert.addButton(withTitle: "OK")
        alert.runModal()
    }
}
