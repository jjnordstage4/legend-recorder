// Generates the small SF Symbol images used by Legend's native toolbar.
// Run: swift scripts/make-ui-icons.swift
import AppKit

let outputDirectory = URL(fileURLWithPath: "Resources/icons", isDirectory: true)
try? FileManager.default.createDirectory(
    at: outputDirectory,
    withIntermediateDirectories: true
)

struct Icon {
    let symbol: String
    let file: String
}

let icons = [
    Icon(symbol: "gearshape", file: "gearshape"),
    Icon(symbol: "arrow.clockwise", file: "refresh"),
]

let colors: [(suffix: String, color: NSColor)] = [
    ("", NSColor(srgbRed: 0.557, green: 0.557, blue: 0.576, alpha: 1.0)),
]

let pointSize: CGFloat = 13
let scale: CGFloat = 2
let canvas = NSSize(width: 18, height: 18)
let pixels = Int(canvas.width * scale)

for icon in icons {
    for variant in colors {
        guard
            let base = NSImage(
                systemSymbolName: icon.symbol,
                accessibilityDescription: nil
            ),
            let configured = base.withSymbolConfiguration(
                NSImage.SymbolConfiguration(pointSize: pointSize, weight: .medium)
                    .applying(NSImage.SymbolConfiguration(paletteColors: [variant.color]))
            )
        else {
            fatalError("Missing SF Symbol \(icon.symbol)")
        }

        guard
            let bitmap = NSBitmapImageRep(
                bitmapDataPlanes: nil,
                pixelsWide: pixels,
                pixelsHigh: pixels,
                bitsPerSample: 8,
                samplesPerPixel: 4,
                hasAlpha: true,
                isPlanar: false,
                colorSpaceName: .deviceRGB,
                bytesPerRow: 0,
                bitsPerPixel: 0
            )
        else {
            fatalError("Could not create bitmap")
        }

        bitmap.size = canvas
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
        configured.draw(
            in: NSRect(origin: .zero, size: canvas),
            from: .zero,
            operation: .sourceOver,
            fraction: 1
        )
        NSGraphicsContext.restoreGraphicsState()

        guard let data = bitmap.representation(using: .png, properties: [:]) else {
            fatalError("Could not encode \(icon.file)-\(variant.suffix)")
        }
        let suffix = variant.suffix.isEmpty ? "" : "-\(variant.suffix)"
        let destination = outputDirectory.appendingPathComponent(
            "\(icon.file)\(suffix).png"
        )
        try data.write(to: destination)
        print(destination.path)
    }
}
