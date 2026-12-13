// An external test editor. Sends synthetic F8/Esc only with its own editor in front.
// Use alongside --live-test, or --smoke for the isolated replay path.
import AppKit
import Carbon.HIToolbox
final class Editor: NSTextView {
    var clicks=0
    override func mouseDown(with event:NSEvent) { clicks+=1; super.mouseDown(with:event) }
    override func keyDown(with event:NSEvent) {}
}
let app=NSApplication.shared
app.setActivationPolicy(.accessory)
let live=CommandLine.arguments.contains("--live")
let screen=NSScreen.screens.first { $0.frame.contains(NSEvent.mouseLocation) }!
let work=screen.visibleFrame
let w=NSWindow(contentRect:NSRect(x:work.midX-300,y:work.minY,width:600,height:180),styleMask:[.titled],backing:.buffered,defer:false)
let editor=Editor(frame:w.contentView!.bounds)
editor.font=NSFont.monospacedSystemFont(ofSize:16,weight:.regular)
editor.string=String(repeating:"VoiceX Lab / Synthetic editor sample for focus & hit testing   12345\n",count:9)
w.title="VoiceX Lab · 编辑器验证"
w.contentView=editor
w.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps:true)
w.makeFirstResponder(editor)
editor.setSelectedRange(NSRange(location:7,length:3))
let origin=CGEvent(source:nil)!.location
func log(_ action:String){
    print(action,"front",app.isActive,"key",w.isKeyWindow,"editor",w.firstResponder===editor,
          "range",editor.selectedRange(),"clicks",editor.clicks)
    fflush(stdout)
}
func after(_ delay:Double,_ fn:@escaping ()->Void){ DispatchQueue.main.asyncAfter(deadline:.now()+delay,execute:fn) }
func key(_ code:Int,_ down:Bool){
    guard w.isKeyWindow && app.isActive else {log("key skipped");return}
    CGEvent(keyboardEventSource:nil,virtualKey:CGKeyCode(code),keyDown:down)?.post(tap:.cghidEventTap)
}
func click(_ dx:CGFloat){
    let p=NSPoint(x:work.midX+dx,y:work.minY+44)
    guard w.isKeyWindow && app.isActive && w.frame.contains(p) else { log("click skipped");return }
    let loc=CGPoint(x:p.x,y:NSScreen.screens[0].frame.maxY-p.y)
    for type in [CGEventType.leftMouseDown,.leftMouseUp] {
        let event=CGEvent(mouseEventSource:nil,mouseType:type,mouseCursorPosition:loc,mouseButton:.left)!
        event.setIntegerValueField(.mouseEventClickState,value:1)
        event.post(tap:.cghidEventTap)
    }
}
print("editor pid",ProcessInfo.processInfo.processIdentifier, "post",CGPreflightPostEventAccess())
after(0.35){log("initial")}
after(1.1){if live {key(kVK_F8,true)}}
after(1.8){log("no-click")}
after(2.0){click(0)}
after(2.3){log("solid")}
after(2.4){click(136)}
after(2.65){log("edge");if live{key(kVK_F8,false)}}
after(3.25){log("released");if live{key(kVK_F8,true)}}
after(4.4){log("second");if live{key(kVK_Escape,true);key(kVK_Escape,false)}}
after(4.6){if live{key(kVK_F8,false)}}
after(5.2){log("after-cancel");if w.isKeyWindow {CGWarpMouseCursorPosition(origin)};exit(0)}
app.run()
