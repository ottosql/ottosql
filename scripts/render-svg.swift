// render-svg.swift <in.svg> <size> <out.png>
// Draws an SVG into a square bitmap with a transparent background, using
// AppKit's own SVG support. Quick Look (qlmanage) isn't used: it paints a
// white page behind the drawing. Refuses to write an icon whose corner isn't
// transparent, since the Dock would show it as a white square.
import AppKit

let args = CommandLine.arguments
guard args.count == 4, let image = NSImage(contentsOfFile: args[1]), let size = Int(args[2]) else {
    FileHandle.standardError.write("usage: render-svg.swift <in.svg> <size> <out.png>\n".data(using: .utf8)!)
    exit(2)
}
let bitmap = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8, samplesPerPixel: 4,
    hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
bitmap.size = NSSize(width: size, height: size)
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
NSGraphicsContext.current!.imageInterpolation = .high
image.draw(in: NSRect(x: 0, y: 0, width: size, height: size), from: .zero, operation: .copy, fraction: 1)
NSGraphicsContext.restoreGraphicsState()

if let corner = bitmap.colorAt(x: 0, y: 0), corner.alphaComponent > 0 {
    FileHandle.standardError.write("\(args[1]) at \(size) px: the corner isn't transparent\n".data(using: .utf8)!)
    exit(1)
}
try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[3]))
