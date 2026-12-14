// Two isolated editors. Only post F8 / Esc while our own editor is active.
// Command-V reads the test pasteboard, never the user's general pasteboard.
import AppKit
import Carbon.HIToolbox

let app = NSApplication.shared
guard CGPreflightPostEventAccess() else {
    print("Missing test event permission")
    exit(2)
}
app.setActivationPolicy(.accessory)
let receiver = CommandLine.arguments[1] != "source"
let newerCopy = CommandLine.arguments[1] == "copy"
let directory = URL(fileURLWithPath: CommandLine.arguments[2])
let syntheticTaps = CommandLine.arguments[3] == "synthetic_translation"
let bridge = ProcessInfo.processInfo.environment["LAB_TEST_RDP"] != nil
if syntheticTaps,
   let session = CGSessionCopyCurrentDictionary() as? [String: Any],
   session["CGSSessionScreenIsLocked"] as? Bool == true {
    print("Unlock the test desktop before running the editor test.")
    exit(2)
}
let handsFree = CommandLine.arguments[3] == "hands_free"
let signal = directory.appendingPathComponent("switch")
let pid = ProcessInfo.processInfo.processIdentifier
let win = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 440, height: 96),
                   styleMask: [.titled], backing: .buffered, defer: false)
win.title = receiver ? "VoiceX Test B" : "VoiceX Test A"
let text = NSTextView(frame: win.contentView!.bounds)
let initial = "前选区后"
text.string = initial
text.isAutomaticQuoteSubstitutionEnabled = false
text.font = .systemFont(ofSize: 18)
win.contentView = text
win.center()
let board = NSPasteboard(name: .init("com.voicex.gpui-lab.test.\(pid)"))
let before = "original synthetic clipboard"
let newer = "newer synthetic copy"
// Model a clipboard owner that renders its data only when the injector asks.
final class SlowOwner: NSObject, NSPasteboardItemDataProvider {
    func pasteboard(_ pasteboard: NSPasteboard?, item: NSPasteboardItem,
                    provideDataForType type: NSPasteboard.PasteboardType) {
        Thread.sleep(forTimeInterval: 0.35)
        item.setString(before, forType: type)
    }
}
let owner = SlowOwner()
var leaked = 0
var pastes = 0
var lostActivation = false
var reactivated = false
if bridge && receiver {
    NotificationCenter.default.addObserver(forName: NSApplication.didResignActiveNotification,
                                           object: app, queue: .main) { _ in lostActivation = true }
    NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification,
                                           object: app, queue: .main) { _ in
        if lostActivation { reactivated = true }
    }
}
let monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp]) { event in
    if [kVK_F8, kVK_Escape].contains(Int(event.keyCode)) {
        leaked += 1
        return nil
    }
    if event.keyCode == kVK_ANSI_V && event.modifierFlags.contains(.command) {
        if event.type == .keyDown {
            guard receiver && win.isKeyWindow && app.isActive && win.firstResponder === text else { exit(3) }
            if bridge {
                guard reactivated,
                      board.types?.contains(.init("org.nspasteboard.TransientType")) == false
                else { print("No reactivation or clipboard not shareable"); exit(3) }
            }
            pastes += 1
            guard text.readSelection(from: board) else { exit(4) }
            if newerCopy {
                board.clearContents()
                board.setString(newer, forType: .string)
            }
        }
        return nil
    }
    return event
}

let activate: @MainActor @Sendable () -> Void = {
    win.makeKeyAndOrderFront(nil)
    app.activate(ignoringOtherApps: true)
    win.makeFirstResponder(text)
    text.setSelectedRange(NSRange(location: 1, length: 2))
}
@Sendable func after(_ interval: Double, _ action: @escaping @MainActor @Sendable () -> Void) {
    DispatchQueue.main.asyncAfter(deadline: .now() + interval, execute: action)
}
let post: @MainActor @Sendable (Int, Bool) -> Void = { code, down in
    guard win.isKeyWindow && app.isActive && win.firstResponder === text &&
            NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else {
        print("Probe lost focus, aborted")
        exit(3)
    }
    guard let event = CGEvent(keyboardEventSource: nil, virtualKey: CGKeyCode(code), keyDown: down) else { exit(7) }
    event.post(tap: .cghidEventTap)
}
after(16) { print("Editor timeout"); exit(4) }
if receiver {
    board.clearContents()
    if bridge {
        let item = NSPasteboardItem()
        guard item.setDataProvider(owner, forTypes: [.string]), board.writeObjects([item]) else { exit(4) }
    } else {
        guard board.setString(before, forType: .string) else { exit(4) }
    }
    FileManager.default.createFile(atPath: directory.appendingPathComponent("ready").path, contents: nil)
    Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { timer in
        guard FileManager.default.fileExists(atPath: signal.path) else { return }
        timer.invalidate()
        DispatchQueue.main.async { activate() }
        if syntheticTaps { return }
        if handsFree {
            after(0.7) { post(kVK_F8, true) }
        }
        after(0.85) { post(kVK_F8, false) }
    }
} else {
    DispatchQueue.main.async { activate() }
    if syntheticTaps {
        Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { timer in
            guard win.isKeyWindow && app.isActive && win.firstResponder === text,
                  NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else { return }
            timer.invalidate()
            FileManager.default.createFile(atPath: directory.appendingPathComponent("source-ready").path, contents: nil)
        }
    } else {
        after(0.4) { post(kVK_F8, true) }
        // Check Esc both during a held key and after the first tap has ended.
        after(handsFree ? 0.55 : 0.85) { post(kVK_F8, false) }
        after(0.7) { post(kVK_Escape, true); post(kVK_Escape, false) }
        after(1.3) { post(kVK_F8, true) }
        if handsFree {
            after(1.45) { post(kVK_F8, false) }
        }
        after(1.8) { FileManager.default.createFile(atPath: signal.path, contents: nil) }
    }
}
let decided = directory.appendingPathComponent("decided")
Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { timer in
    guard FileManager.default.fileExists(atPath: decided.path) else { return }
    timer.invalidate()
    // Check A before B exits. Allow the injector's delayed restore to run in B.
    after(receiver ? 1.4 : 0.2) {
        let value = text.string
        if !receiver {
            let ok = value == initial && leaked == 0 && !win.isKeyWindow
            print("source unchanged=\(value == initial) leaked=\(leaked) inactive=\(!win.isKeyWindow)")
            exit(ok ? 0 : 6)
        }
        let expected = ProcessInfo.processInfo.environment["LAB_EXPECT"]!
        let replaced = value.hasPrefix("前") && value.hasSuffix("后") && !value.contains("选区")
            && value.components(separatedBy: expected).count == 2
        let clipboardOK = board.string(forType: .string) == (newerCopy ? newer : before)
        board.clearContents()
        print("receiver replacement=\(replaced) leaked=\(leaked) pastes=\(pastes) clipboard=\(clipboardOK)")
        exit(replaced && leaked == 0 && pastes == 1 && clipboardOK ? 0 : 5)
    }
}
app.run()
