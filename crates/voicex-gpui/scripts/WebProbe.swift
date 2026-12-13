import AppKit
import WebKit
final class Sink: NSObject, WKScriptMessageHandler {
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        guard let json = message.body as? String else { exit(3) }
        do { try json.write(toFile: CommandLine.arguments[2], atomically: true, encoding: .utf8) }
        catch { print(error); exit(4) }
        exit(0)
    }
}
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let frame = NSScreen.main!.visibleFrame
let w = (frame.width * 0.8).rounded(.down) + 40
let rect = NSRect(x: frame.midX - w/2, y:frame.minY+4, width:w, height:152)
let panel = NSPanel(contentRect:rect,styleMask:[.borderless,.nonactivatingPanel],backing:.buffered,defer:false)
panel.isOpaque=false
panel.backgroundColor = .clear
panel.hasShadow=false
panel.hidesOnDeactivate=false
panel.ignoresMouseEvents=true
panel.level=NSWindow.Level(rawValue:999)
let config=WKWebViewConfiguration()
config.websiteDataStore = .nonPersistent()
config.userContentController.add(Sink(), name:"result")
let view=WKWebView(frame:panel.contentView!.bounds,configuration:config)
view.setValue(false, forKey:"drawsBackground")
panel.contentView=view
let url=URL(fileURLWithPath:CommandLine.arguments[1])
view.loadFileURL(url,allowingReadAccessTo:url)
panel.orderFrontRegardless()
DispatchQueue.main.asyncAfter(deadline:.now()+48){exit(5)}
app.run()
