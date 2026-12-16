// Run with Swift on an unlocked Mac after granting Lab its input permissions.
// Start the ordinary app with a temporary HOME. No keys are synthesized.
import CoreGraphics
import Foundation
import SQLite3

enum Failure: Error { case fixture, listenerUnavailable, startup, eventTap }

let files = FileManager.default
let home = files.temporaryDirectory.appendingPathComponent("vx-keys-\(UUID().uuidString)")
let root = home.appendingPathComponent("Library/Application Support/com.voicex.gpui-lab")
let folder = root.appendingPathComponent("dictation")
let app = ProcessInfo.processInfo.environment["LAB_APP"] ??
    URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../../target/VoiceX Lab.app").path

func seed() throws {
    try files.createDirectory(at: folder, withIntermediateDirectories: true)
    var db: OpaquePointer?
    defer { sqlite3_close(db) }
    // Unreachable hardware key codes keep this test from claiming real shortcuts.
    let sql = """
        CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        INSERT INTO user_config VALUES ('app_settings', '{
          "hotkeyDefaultsVersion":1, "hotkeyConfig":"45001|0|0", "ttsProviderType":"edge",
          "ttsHotkeyConfig":"45002|0|0", "ttsTranslateHotkeyConfig":"45003|0|0",
          "ttsSummaryHotkeyConfig":"45004|0|0"
        }');
        """
    guard sqlite3_open(folder.appendingPathComponent("voicex.db").path, &db) == SQLITE_OK,
          sqlite3_exec(db, sql, nil, nil, nil) == SQLITE_OK else { throw Failure.fixture }
}

func listening(_ pid: pid_t) throws -> Bool {
    var count: UInt32 = 0
    guard CGGetEventTapList(0, nil, &count) == .success else { throw Failure.eventTap }
    var taps = Array(repeating: CGEventTapInformation(), count: Int(count))
    guard CGGetEventTapList(count, &taps, &count) == .success else { throw Failure.eventTap }
    let mask: CGEventMask = (1 << CGEventType.keyDown.rawValue) | (1 << CGEventType.keyUp.rawValue)
    return taps.prefix(Int(count)).filter {
        $0.tappingProcess == pid && $0.enabled && $0.options == .defaultTap &&
        $0.eventsOfInterest & mask == mask
    }.count == 1
}

func launch() throws {
    let child = Process()
    child.executableURL = URL(fileURLWithPath: app).appendingPathComponent("Contents/MacOS/voicex-gpui")
    child.environment = ProcessInfo.processInfo.environment.merging(["HOME": home.path, "VOICEX_TRACE": "1"]) { _, new in new }
    child.arguments = ["--hidden"]
    try child.run()
    defer {
        if child.isRunning { child.terminate() }
        child.waitUntilExit()
    }
    for _ in 0..<100 {
        Thread.sleep(forTimeInterval: 0.1)
        guard child.isRunning else { throw Failure.startup }
        let logs = try files.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
        guard let log = logs.first(where: { $0.lastPathComponent.hasSuffix("-\(child.processIdentifier).tsv") }) else { continue }
        let trace = try String(contentsOf: log, encoding: .utf8)
        if trace.contains("hotkey_unavailable") || trace.contains("hook_failed") { throw Failure.listenerUnavailable }
        if trace.contains("hotkey_bindings reading=3"), trace.contains("exclusive_hotkey true"),
           try listening(child.processIdentifier) { return }
    }
    throw Failure.startup
}

do {
    defer { try? files.removeItem(at: home) }
    try seed()
    try launch()
    try launch()
    print("PASS one active keyboard tap and three reading shortcuts on both launches")
} catch {
    print("FAIL hotkey startup: \(error)")
    exit(1)
}
