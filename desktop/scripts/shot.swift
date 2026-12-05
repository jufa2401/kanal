// Screenshots and mouse input for the running desktop app, for checking the screens on the Mac mini (no window is
// opened on the build host). Needs the Screen Recording and Accessibility permissions of the terminal running it.
//
//   swiftc -O desktop/scripts/shot.swift -o /tmp/shot
//   SHOT_PID=1234 /tmp/shot ...  # only the window of that process (when several kanal run)
//   /tmp/shot window            # prints "id x y w h" of kanal's window
//   /tmp/shot capture OUT.png   # the window, as a PNG
//   /tmp/shot scroll X Y DY     # the wheel at X,Y: DY px (negative: rows further down come into view)
//   /tmp/shot key NAME          # a key for the frontmost app: i escape return space left right up down
//   /tmp/shot move X Y          # the pointer to X,Y inside the window (logical px from its top left): hover
//   /tmp/shot click X Y [right|long]   # a click at X,Y inside the window (logical px from its top left);
//                                      # right: the right button, long: the left button held 0.8 s
import AppKit
import CoreGraphics
import Foundation

let wantedPid = ProcessInfo.processInfo.environment["SHOT_PID"].flatMap { Int($0) }

func windowInfo() -> (id: CGWindowID, rect: CGRect)? {
    // On screen first; a window on another Space (another app is full screen) is only in the whole list
    for options in [CGWindowListOption.optionOnScreenOnly, CGWindowListOption.optionAll] {
        if let found = firstWindow(options) { return found }
    }
    return nil
}

func firstWindow(_ options: CGWindowListOption) -> (id: CGWindowID, rect: CGRect)? {
    guard let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else { return nil }
    for w in list {
        if let pid = wantedPid {
            if (w[kCGWindowOwnerPID as String] as? Int) != pid { continue }
        } else {
            guard let owner = w[kCGWindowOwnerName as String] as? String, owner == "kanal" || owner == "Kanal" else { continue }
        }
        guard let b = w[kCGWindowBounds as String] as? [String: CGFloat], let id = w[kCGWindowNumber as String] as? Int else { continue }
        let rect = CGRect(x: b["X"] ?? 0, y: b["Y"] ?? 0, width: b["Width"] ?? 0, height: b["Height"] ?? 0)
        if rect.width > 300 { return (CGWindowID(id), rect) }
    }
    return nil
}

func post(_ type: CGEventType, _ at: CGPoint, _ button: CGMouseButton) {
    CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: at, mouseButton: button)?.post(tap: .cghidEventTap)
}

let args = CommandLine.arguments
guard args.count >= 2, let win = windowInfo() else {
    print("usage: shot window | capture OUT.png | click X Y [right|long]   (is kanal running?)")
    exit(2)
}
switch args[1] {
case "window":
    print(win.id, Int(win.rect.minX), Int(win.rect.minY), Int(win.rect.width), Int(win.rect.height))
case "capture" where args.count >= 3:
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    p.arguments = ["-x", "-o", "-l", String(win.id), args[2]]
    try p.run()
    p.waitUntilExit()
case "click" where args.count >= 4:
    let at = CGPoint(x: win.rect.minX + (Double(args[2]) ?? 0), y: win.rect.minY + (Double(args[3]) ?? 0))
    let mode = args.count > 4 ? args[4] : "left"
    post(.mouseMoved, at, .left)
    usleep(300_000)
    switch mode {
    case "right":
        post(.rightMouseDown, at, .right)
        usleep(80_000)
        post(.rightMouseUp, at, .right)
    case "long":
        post(.leftMouseDown, at, .left)
        usleep(800_000)
        post(.leftMouseUp, at, .left)
    default:
        post(.leftMouseDown, at, .left)
        usleep(60_000)
        post(.leftMouseUp, at, .left)
    }
case "move" where args.count >= 4:
    // The pointer to X,Y (hover: the player's seek bar shows its preview there)
    post(.mouseMoved, CGPoint(x: win.rect.minX + (Double(args[2]) ?? 0), y: win.rect.minY + (Double(args[3]) ?? 0)), .left)
case "scroll" where args.count >= 5:
    let at = CGPoint(x: win.rect.minX + (Double(args[2]) ?? 0), y: win.rect.minY + (Double(args[3]) ?? 0))
    post(.mouseMoved, at, .left)
    usleep(200_000)
    CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: Int32(args[4]) ?? 0, wheel2: 0, wheel3: 0)?.post(tap: .cghidEventTap)
case "key" where args.count >= 3:
    let codes: [String: CGKeyCode] = ["i": 34, "escape": 53, "return": 36, "space": 49, "left": 123, "right": 124, "down": 125, "up": 126]
    guard let code = codes[args[2]] else { print("unknown key"); exit(2) }
    for down in [true, false] {
        CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)?.post(tap: .cghidEventTap)
        usleep(60_000)
    }
default:
    print("unknown command")
    exit(2)
}
