// Posts one simulated trackpad swipe (continuous pixel scroll with gesture phases) at X,Y:
//   swift swipe.swift X Y DX DY STEPS
// Each step scrolls DX,DY px with a little jitter on the other axis, like a real finger.
import CoreGraphics
import Foundation

let a = CommandLine.arguments
guard a.count == 6, let x = Double(a[1]), let y = Double(a[2]), let dx = Int32(a[3]), let dy = Int32(a[4]), let steps = Int(a[5]) else {
    FileHandle.standardError.write("usage: swipe.swift X Y DX DY STEPS\n".data(using: .utf8)!)
    exit(2)
}
CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left)?.post(tap: .cghidEventTap)
usleep(150_000)

func post(_ dx: Int32, _ dy: Int32, phase: Int64) {
    guard let e = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) else { return }
    e.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
    e.setIntegerValueField(CGEventField(rawValue: 99)!, value: phase) // kCGScrollWheelEventScrollPhase
    e.location = CGPoint(x: x, y: y)
    e.post(tap: .cghidEventTap)
}
post(0, 0, phase: 128) // may begin
for i in 0..<steps {
    let jx: Int32 = dx == 0 ? (i % 2 == 0 ? 3 : -2) : dx
    let jy: Int32 = dy == 0 ? (i % 2 == 0 ? 3 : -2) : dy
    post(jx, jy, phase: i == 0 ? 1 : 2) // began, then changed
    usleep(16_000)
}
post(0, 0, phase: 4) // ended
