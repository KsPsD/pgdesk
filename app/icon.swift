// 앱 아이콘(1024px PNG)을 그린다: 표 한 장과 강조된 행.
import AppKit

let size = 1024
let image = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8,
    samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: image)
func box(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ r: CGFloat, _ color: NSColor) {
    color.setFill()
    NSBezierPath(roundedRect: NSRect(x: x, y: y, width: w, height: h), xRadius: r, yRadius: r).fill()
}
box(100, 100, 824, 824, 185, NSColor(red: 0.04, green: 0.42, blue: 0.38, alpha: 1))
for (row, y) in [660, 520, 380, 240].enumerated() {
    let color = row == 2 ? NSColor(red: 0.55, green: 0.93, blue: 0.86, alpha: 1) : NSColor(white: 1, alpha: row == 0 ? 1 : 0.6)
    box(240, CGFloat(y), 150, 90, 20, color)
    box(420, CGFloat(y), 364, 90, 20, color)
}
try! image.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
