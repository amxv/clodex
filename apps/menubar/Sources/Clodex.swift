import Foundation

struct CommandResult {
    let exitCode: Int32
    let output: String

    var succeeded: Bool { exitCode == 0 }
    var trimmed: String { output.trimmingCharacters(in: .whitespacesAndNewlines) }
}

/// What `clodex status --json` reports.
struct RuntimeStatus {
    var configured: Bool
    var running: Bool
    var connectorURL: String?
    var relayState: String?
    var startDir: String?
    var expiresAtMs: Double?
    var nowMs: Double?
    var backgroundTasks: Int
    /// Things to act on: failed updates, a relay that needs `clodex setup`.
    var notices: [String] = []
    /// A newer release than the installed one, if the last check found one.
    var availableVersion: String?

    static let unknown = RuntimeStatus(
        configured: false, running: false, connectorURL: nil, relayState: nil,
        startDir: nil, expiresAtMs: nil, nowMs: nil, backgroundTasks: 0
    )

    init(configured: Bool, running: Bool, connectorURL: String?, relayState: String?,
         startDir: String?, expiresAtMs: Double?, nowMs: Double?, backgroundTasks: Int) {
        self.configured = configured
        self.running = running
        self.connectorURL = connectorURL
        self.relayState = relayState
        self.startDir = startDir
        self.expiresAtMs = expiresAtMs
        self.nowMs = nowMs
        self.backgroundTasks = backgroundTasks
    }

    init?(json: String) {
        guard let data = json.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        let state = object["state"] as? [String: Any]
        let relay = state?["relay"] as? [String: Any]
        self.init(
            configured: object["connector_url"] is String,
            running: object["running"] as? Bool ?? false,
            connectorURL: object["connector_url"] as? String,
            relayState: relay?["state"] as? String,
            startDir: state?["start_dir"] as? String,
            expiresAtMs: (state?["expires_at"] as? NSNumber)?.doubleValue,
            nowMs: (state?["now"] as? NSNumber)?.doubleValue,
            backgroundTasks: (state?["background_tasks"] as? [Any])?.count ?? 0
        )
        notices = object["notices"] as? [String] ?? []
        let update = object["update"] as? [String: Any]
        if let latest = update?["latest_version"] as? String,
           let current = update?["current_version"] as? String,
           Self.isNewer(latest, than: current) {
            availableVersion = latest
        }
    }

    /// Compare "1.2.3" versions (pre-release suffixes are ignored).
    static func isNewer(_ a: String, than b: String) -> Bool {
        func parts(_ v: String) -> [Int] {
            let core = v.split(separator: "-").first.map(String.init) ?? v
            return core.split(separator: ".").map { Int($0) ?? 0 }
        }
        let x = parts(a), y = parts(b)
        for i in 0..<max(x.count, y.count) {
            let l = i < x.count ? x[i] : 0, r = i < y.count ? y[i] : 0
            if l != r { return l > r }
        }
        return false
    }

    /// Time left before the TTL stops clodex, e.g. "3h 12m".
    var ttlRemaining: String? {
        guard let expires = expiresAtMs, let now = nowMs else { return nil }
        let seconds = max(0, Int((expires - now) / 1000))
        let days = seconds / 86_400
        let hours = (seconds % 86_400) / 3600
        let minutes = (seconds % 3600) / 60
        if days > 0 { return "\(days)d \(hours)h" }
        if hours > 0 { return "\(hours)h \(minutes)m" }
        if minutes > 0 { return "\(minutes)m" }
        return "\(seconds)s"
    }
}

/// What `clodex pair --json` reports.
struct PairingCode: Decodable {
    let code: String
    let expires_in: Int
    let connector_url: String
}

/// What `clodex update --check --json` reports.
struct UpdateCheck: Decodable {
    let current_version: String
    let latest_version: String
    let update_available: Bool
}

/// What `clodex autostart status --json` reports.
struct LoginPreferences: Decodable {
    let start_folder: String?
    let launch_tunnel_at_login: Bool
    /// Missing from older CLIs, where there were no automatic updates.
    let automatic_updates: Bool?
}

/// Runs the `clodex` CLI. The menu bar app holds no state of its own.
struct Clodex {
    let executable: URL

    func run(_ arguments: [String], environment: [String: String]? = nil) -> CommandResult {
        let process = Process()
        let outputPipe = Pipe()
        process.executableURL = executable
        process.arguments = arguments
        if let environment { process.environment = environment }
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = outputPipe
        process.standardError = outputPipe
        do {
            try process.run()
            let data = outputPipe.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            return CommandResult(exitCode: process.terminationStatus,
                                 output: String(decoding: data, as: UTF8.self))
        } catch {
            return CommandResult(exitCode: -1, output: "\(executable.path): \(error.localizedDescription)")
        }
    }

    /// Run in the background, then call back on the main thread.
    func runAsync(_ arguments: [String], loginEnvironment: Bool = false,
                  completion: @escaping @MainActor (CommandResult) -> Void) {
        DispatchQueue.global(qos: .userInitiated).async {
            var environment: [String: String]?
            if loginEnvironment {
                environment = captureLoginShellEnvironment()
                if environment == nil {
                    let failure = CommandResult(
                        exitCode: -1,
                        output: "Could not read your login-shell environment to start clodex."
                    )
                    DispatchQueue.main.async { completion(failure) }
                    return
                }
            }
            let result = run(arguments, environment: environment)
            DispatchQueue.main.async { completion(result) }
        }
    }

    func status() -> RuntimeStatus {
        let result = run(["status", "--json"])
        guard result.succeeded, let status = RuntimeStatus(json: result.output) else {
            return .unknown
        }
        return status
    }

    func loginPreferences() -> LoginPreferences? {
        let result = run(["autostart", "status", "--json"])
        guard result.succeeded, let data = result.output.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(LoginPreferences.self, from: data)
    }
}
