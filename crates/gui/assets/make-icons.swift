// Draws the Nemo app icon: the logo of the GUI's top bar (a dark rounded
// square with a bold white "N", see `TopBar` in ui/theme.slint) as PNG files.
//
// Run from this directory on macOS:
//
//     swift make-icons.swift
//
// It writes `icon.png` (512 px, full canvas, for Windows and Linux),
// `icon-macos.png` (512 px, with the margin macOS icons keep around the
// square) and the sizes `nemo.ico` and `nemo.icns` are built from. The script
// itself builds both: `nemo.ico` with PNG entries, `nemo.icns` with iconutil.

import AppKit
import Foundation

let square = NSColor(srgbRed: 0x1B / 255.0, green: 0x1F / 255.0, blue: 0x24 / 255.0, alpha: 1)

/// Renders the icon at `size` pixels. `inset` is the share of the canvas left
/// empty on each side.
func render(size: Int, inset: Double) -> Data {
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    rep.size = NSSize(width: size, height: size)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

    let s = Double(size)
    let side = s * (1 - 2 * inset)
    let rect = NSRect(x: s * inset, y: s * inset, width: side, height: side)
    // Same proportions as the top bar: 28 px square, 7 px corners.
    square.setFill()
    NSBezierPath(roundedRect: rect, xRadius: side / 4, yRadius: side / 4).fill()

    let font = NSFont.systemFont(ofSize: side * 0.5, weight: .bold)
    let text = NSAttributedString(
        string: "N", attributes: [.font: font, .foregroundColor: NSColor.white])
    let width = text.size().width
    // Centers the capital letter, not the line box.
    let baseline = rect.midY - font.capHeight / 2
    text.draw(at: NSPoint(x: rect.midX - width / 2, y: baseline + font.descender))

    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .png, properties: [:])!
}

func write(_ data: Data, _ path: String) {
    try! data.write(to: URL(fileURLWithPath: path))
}

// macOS icons leave about 10% of the canvas around the square (824 of 1024).
let macInset = 100.0 / 1024.0

write(render(size: 512, inset: 0), "icon.png")
write(render(size: 512, inset: macInset), "icon-macos.png")

// Windows: one ICO with PNG entries.
let icoSizes = [16, 24, 32, 48, 64, 128, 256]
let images = icoSizes.map { render(size: $0, inset: 0) }
var ico = Data()
func le16(_ v: Int) { var x = UInt16(v).littleEndian; ico.append(Data(bytes: &x, count: 2)) }
func le32(_ v: Int) { var x = UInt32(v).littleEndian; ico.append(Data(bytes: &x, count: 4)) }
le16(0); le16(1); le16(icoSizes.count)
var offset = 6 + 16 * icoSizes.count
for (size, png) in zip(icoSizes, images) {
    ico.append(UInt8(size % 256)); ico.append(UInt8(size % 256))
    ico.append(0); ico.append(0)
    le16(1); le16(32); le32(png.count); le32(offset)
    offset += png.count
}
images.forEach { ico.append($0) }
write(ico, "nemo.ico")

// macOS: an iconset directory turned into an ICNS by iconutil.
let iconset = FileManager.default.temporaryDirectory
    .appendingPathComponent("nemo-\(ProcessInfo.processInfo.processIdentifier).iconset")
try! FileManager.default.createDirectory(at: iconset, withIntermediateDirectories: true)
for base in [16, 32, 128, 256, 512] {
    write(render(size: base, inset: macInset), iconset.appendingPathComponent("icon_\(base)x\(base).png").path)
    write(render(size: base * 2, inset: macInset), iconset.appendingPathComponent("icon_\(base)x\(base)@2x.png").path)
}
let iconutil = Process()
iconutil.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
iconutil.arguments = ["-c", "icns", iconset.path, "-o", "nemo.icns"]
try! iconutil.run()
iconutil.waitUntilExit()
try? FileManager.default.removeItem(at: iconset)
