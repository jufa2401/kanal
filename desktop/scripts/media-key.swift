// Presses a media key the way the keyboard does (an NX system-defined event), for checking the app's
// MPRemoteCommandCenter handlers: the app logs "remote command Toggle (MPRemoteCommandCenter)".
//
//   swift desktop/scripts/media-key.swift play|next|previous
//
// macOS sends the key to the app that last set Now Playing (Kanal while it plays). The skip ±10 s commands have
// no key: use the buttons of the Now Playing panel in the menu bar or Control Center. Posting events needs the
// Accessibility permission for the terminal that runs this.
import AppKit

let codes = ["play": 16, "next": 17, "previous": 18]
guard CommandLine.arguments.count == 2, let code = codes[CommandLine.arguments[1]] else {
    print("usage: media-key.swift play|next|previous")
    exit(2)
}
for down in [true, false] {
    let flags = NSEvent.ModifierFlags(rawValue: down ? 0xa00 : 0xb00)
    let data1 = (code << 16) | ((down ? 0xa : 0xb) << 8)
    let event = NSEvent.otherEvent(
        with: .systemDefined, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
        subtype: 8, data1: data1, data2: -1)
    event?.cgEvent?.post(tap: .cghidEventTap)
    usleep(50_000)
}
