// Draws the Kanal app icon at every size an .iconset holds. Our own drawing: no letters of DR's, no red, nothing of DR's
// marks. The icon is a K on a small TV screen on a deep petrol tile (see desktop/docs/icon.md for the options considered).
//
//   swift desktop/scripts/make-icon.swift OUT.iconset
//   swift desktop/scripts/make-icon.swift OUT_DIR 80 130     # given pixel sizes as icon-<N>.png (the TV app's icons)
//   KANAL_ICON_OPTION=a|b|c swift ...                         # the other two options of docs/icon.md (default b, the one in use)
//
// Drawn from shapes at each size (not one picture scaled down), so the small sizes stay sharp: under 96 px the screen
// frame and stand are left out and the K fills the tile. bundle.sh runs this and turns the folder into AppIcon.icns
// with iconutil; make-icons.sh redraws the committed icons.
import AppKit

let args = CommandLine.arguments
guard args.count >= 2, args.dropFirst(2).allSatisfy({ Int($0).map { $0 > 0 } ?? false }) else {
    FileHandle.standardError.write("usage: make-icon.swift OUT.iconset | make-icon.swift OUT_DIR PX...\n".data(using: .utf8)!)
    exit(2)
}
let out = URL(fileURLWithPath: args[1])
try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
let option = (ProcessInfo.processInfo.environment["KANAL_ICON_OPTION"] ?? "b").lowercased()

func rgb(_ hex: UInt32, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat((hex >> 16) & 255) / 255, green: CGFloat((hex >> 8) & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: alpha)
}

// Palette: deep petrol (a canal in winter light), warm cream, amber. Nothing red, nothing indigo.
let petrolTop = rgb(0x15606F), petrolBottom = rgb(0x0A3641), screen = rgb(0x062A33)
let cream = rgb(0xF6EFE2), amber = rgb(0xF2A93B), amberDeep = rgb(0xD9861A)

/// A rounded triangle pointing right, `h` tall, centred on (cx, cy)
func playPath(cx: CGFloat, cy: CGFloat, h: CGFloat, s: CGFloat, round: CGFloat) -> NSBezierPath {
    let w = h * 0.9
    let x0 = cx - w / 2 + w * 0.08  // optically centred: a little right of the box's middle
    let p = NSBezierPath()
    p.move(to: NSPoint(x: x0 * s, y: (cy + h / 2) * s))
    p.line(to: NSPoint(x: x0 * s, y: (cy - h / 2) * s))
    p.line(to: NSPoint(x: (x0 + w) * s, y: cy * s))
    p.close()
    p.lineJoinStyle = .round
    p.lineWidth = round * s
    return p
}

func fillStroke(_ p: NSBezierPath, _ c: NSColor) {
    c.setFill(); c.setStroke(); p.fill(); p.stroke()
}

/// The K: a stem and two arms with round ends; the lower arm in amber
func drawK(cx: CGFloat, cy: CGFloat, h: CGFloat, thick: CGFloat, s: CGFloat) {
    let w = h * 0.78
    let left = cx - w / 2 + thick * 0.15
    let stemX = left, armFrom = NSPoint(x: left + thick * 0.55, y: cy)
    let armTo = left + w - thick * 0.5
    func line(_ a: NSPoint, _ b: NSPoint, _ c: NSColor) {
        let p = NSBezierPath()
        p.move(to: NSPoint(x: a.x * s, y: a.y * s)); p.line(to: NSPoint(x: b.x * s, y: b.y * s))
        p.lineWidth = thick * s; p.lineCapStyle = .round
        c.setStroke(); p.stroke()
    }
    line(NSPoint(x: stemX, y: cy - h / 2 + thick / 2), NSPoint(x: stemX, y: cy + h / 2 - thick / 2), cream)
    line(armFrom, NSPoint(x: armTo, y: cy + h / 2 - thick / 2), cream)
    line(armFrom, NSPoint(x: armTo, y: cy - h / 2 + thick / 2), amber)
}

func wave(y: CGFloat, from x0: CGFloat, to x1: CGFloat, amp: CGFloat, length: CGFloat, thick: CGFloat, s: CGFloat, _ c: NSColor) {
    let p = NSBezierPath()
    var x = x0
    p.move(to: NSPoint(x: x * s, y: y * s))
    while x < x1 {
        p.curve(to: NSPoint(x: (x + length / 2) * s, y: y * s),
                controlPoint1: NSPoint(x: (x + length / 6) * s, y: (y + amp * 1.33) * s),
                controlPoint2: NSPoint(x: (x + length / 3) * s, y: (y + amp * 1.33) * s))
        p.curve(to: NSPoint(x: (x + length) * s, y: y * s),
                controlPoint1: NSPoint(x: (x + length * 2 / 3) * s, y: (y - amp * 1.33) * s),
                controlPoint2: NSPoint(x: (x + length * 5 / 6) * s, y: (y - amp * 1.33) * s))
        x += length
    }
    p.lineWidth = thick * s; p.lineCapStyle = .round
    c.setStroke(); p.stroke()
}

func draw(_ px: Int) -> NSBitmapImageRep {
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
        isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    rep.size = NSSize(width: px, height: px)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let s = CGFloat(px) / 1024  // laid out on Apple's 1024 grid
    let small = px < 96

    // The tile: Apple's icon grid (824 of 1024, corner 185), with a soft shadow under it
    let inset: CGFloat = small ? 64 : 100
    let rect = NSRect(x: inset * s, y: inset * s, width: (1024 - 2 * inset) * s, height: (1024 - 2 * inset) * s)
    let tile = NSBezierPath(roundedRect: rect, xRadius: 185 * s, yRadius: 185 * s)
    NSGraphicsContext.saveGraphicsState()
    if !small {
        let shadow = NSShadow()
        shadow.shadowColor = NSColor(white: 0, alpha: 0.30)
        shadow.shadowOffset = NSSize(width: 0, height: -12 * s)
        shadow.shadowBlurRadius = 24 * s
        shadow.set()
    }
    (option == "c" ? cream : petrolBottom).setFill()
    tile.fill()
    NSGraphicsContext.restoreGraphicsState()
    if option != "c" { NSGradient(starting: petrolTop, ending: petrolBottom)!.draw(in: tile, angle: -90) }

    switch option {
    case "a":  // conservative: a play glyph and a progress bar, in the new colours
        fillStroke(playPath(cx: 512, cy: small ? 540 : 580, h: small ? 440 : 360, s: s, round: 46), cream)
        if !small {
            let track = NSBezierPath(roundedRect: NSRect(x: 252 * s, y: 236 * s, width: 520 * s, height: 44 * s), xRadius: 22 * s, yRadius: 22 * s)
            cream.withAlphaComponent(0.28).setFill(); track.fill()
            let done = NSBezierPath(roundedRect: NSRect(x: 252 * s, y: 236 * s, width: 250 * s, height: 44 * s), xRadius: 22 * s, yRadius: 22 * s)
            amber.setFill(); done.fill()
        }
    case "c":  // divergent: cream tile, two canal waves under a play glyph (kanal = channel and canal)
        fillStroke(playPath(cx: 512, cy: small ? 590 : 600, h: small ? 330 : 270, s: s, round: 40), petrolBottom)
        wave(y: small ? 400 : 390, from: 262, to: 762, amp: 34, length: 250, thick: small ? 84 : 56, s: s, amberDeep)
        if !small { wave(y: 270, from: 262, to: 762, amp: 34, length: 250, thick: 56, s: s, petrolTop) }
    default:  // b, strong fit: a K on a small TV screen
        if small {
            drawK(cx: 512, cy: 512, h: 500, thick: 130, s: s)
        } else {
            let scr = NSBezierPath(roundedRect: NSRect(x: 190 * s, y: 300 * s, width: 644 * s, height: 470 * s), xRadius: 96 * s, yRadius: 96 * s)
            screen.setFill(); scr.fill()
            drawK(cx: 512, cy: 535, h: 320, thick: 78, s: s)
            let stand = NSBezierPath(roundedRect: NSRect(x: 392 * s, y: 226 * s, width: 240 * s, height: 34 * s), xRadius: 17 * s, yRadius: 17 * s)
            cream.withAlphaComponent(0.55).setFill(); stand.fill()
        }
    }
    NSGraphicsContext.restoreGraphicsState()
    return rep
}

let sizes = args.dropFirst(2).compactMap { Int($0) }
if !sizes.isEmpty {
    for px in sizes {
        try draw(px).representation(using: .png, properties: [:])!.write(to: out.appendingPathComponent("icon-\(px).png"))
    }
    exit(0)
}

for (points, scale) in [(16, 1), (16, 2), (32, 1), (32, 2), (128, 1), (128, 2), (256, 1), (256, 2), (512, 1), (512, 2)] {
    let name = "icon_\(points)x\(points)" + (scale == 2 ? "@2x" : "") + ".png"
    let png = draw(points * scale).representation(using: .png, properties: [:])!
    try png.write(to: out.appendingPathComponent(name))
}
