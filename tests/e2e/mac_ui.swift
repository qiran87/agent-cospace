// Minimal macOS GUI probe for the isolated Wake acceptance fixture.
// Coordinates are display points, not Retina screenshot pixels.
import AppKit
import ApplicationServices
import Foundation

let args = CommandLine.arguments
guard args.count >= 2, AXIsProcessTrusted() else { exit(2) }
switch args[1] {
case "activate":
    guard let app = NSWorkspace.shared.runningApplications.first(where: {
        $0.localizedName?.lowercased() == "wake"
    }) else { exit(3) }
    if !app.activate() { exit(4) }
case "click":
    guard args.count == 4, let x = Double(args[2]), let y = Double(args[3]) else { exit(3) }
    let point = CGPoint(x: x, y: y)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown,
            mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp,
            mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
    Thread.sleep(forTimeInterval: 0.1)
case "scroll":
    guard args.count == 5, let x = Double(args[2]), let y = Double(args[3]),
          let lines = Int32(args[4]) else { exit(3) }
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
            mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)?
        .post(tap: .cghidEventTap)
    CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1,
            wheel1: lines, wheel2: 0, wheel3: 0)?.post(tap: .cghidEventTap)
    Thread.sleep(forTimeInterval: 0.2)
case "type":
    let input = FileHandle.standardInput.readDataToEndOfFile()
    guard let string = String(data: input, encoding: .utf8) else { exit(3) }
    for unit in string.utf16 {
        var character = unit
        for down in [true, false] {
            let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down)
            event?.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
            event?.post(tap: .cghidEventTap)
            Thread.sleep(forTimeInterval: 0.01)
        }
    }
    Thread.sleep(forTimeInterval: 0.2)
case "select-all":
    for down in [true, false] {
        let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down)
        event?.flags = .maskCommand
        event?.post(tap: .cghidEventTap)
    }
    Thread.sleep(forTimeInterval: 0.1)
case "focused-role":
    var focused: CFTypeRef?
    let result = AXUIElementCopyAttributeValue(AXUIElementCreateSystemWide(),
                                               kAXFocusedUIElementAttribute as CFString, &focused)
    guard result == .success, let element = focused else { exit(5) }
    var role: CFTypeRef?
    let roleResult = AXUIElementCopyAttributeValue(element as! AXUIElement,
                                                   kAXRoleAttribute as CFString, &role)
    guard roleResult == .success else { exit(6) }
    print(role ?? "unknown")
case "set-focused":
    let input = FileHandle.standardInput.readDataToEndOfFile()
    guard let string = String(data: input, encoding: .utf8) else { exit(3) }
    var focused: CFTypeRef?
    let result = AXUIElementCopyAttributeValue(AXUIElementCreateSystemWide(),
                                               kAXFocusedUIElementAttribute as CFString, &focused)
    guard result == .success, let element = focused else { exit(5) }
    guard AXUIElementSetAttributeValue(element as! AXUIElement,
                                      kAXValueAttribute as CFString, string as CFString) == .success else { exit(6) }
case "paste":
    let input = FileHandle.standardInput.readDataToEndOfFile()
    guard let string = String(data: input, encoding: .utf8) else { exit(3) }
    let board = NSPasteboard.general
    let saved = (board.pasteboardItems ?? []).map { item in
        item.types.compactMap { kind -> (NSPasteboard.PasteboardType, Data)? in
            item.data(forType: kind).map { (kind, $0) }
        }
    }
    board.clearContents()
    board.setString(string, forType: .string)
    Thread.sleep(forTimeInterval: 0.05)
    for down in [true, false] {
        let event = CGEvent(keyboardEventSource: nil, virtualKey: 9, keyDown: down)
        event?.flags = .maskCommand
        event?.post(tap: .cghidEventTap)
        Thread.sleep(forTimeInterval: 0.05)
    }
    Thread.sleep(forTimeInterval: 0.3)
    board.clearContents()
    let restored = saved.map { data -> NSPasteboardItem in
        let item = NSPasteboardItem()
        for (kind, value) in data { item.setData(value, forType: kind) }
        return item
    }
    if !restored.isEmpty { board.writeObjects(restored) }
default:
    exit(3)
}
