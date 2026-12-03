// Renders PDF pages to PNG, to look at the layout:  swift pages-to-png.swift in.pdf outdir 1 2 5 …
import AppKit
import PDFKit
let a = CommandLine.arguments
guard a.count >= 4, let doc = PDFDocument(url: URL(fileURLWithPath: a[1])) else { exit(2) }
let dir = URL(fileURLWithPath: a[2], isDirectory: true)
try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
for n in a[3...].compactMap({ Int($0) }) {
    guard let page = doc.page(at: n - 1) else { continue }
    let img = page.thumbnail(of: NSSize(width: 1190, height: 1684), for: .mediaBox)
    guard let tiff = img.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff), let png = rep.representation(using: .png, properties: [:]) else { continue }
    try? png.write(to: dir.appendingPathComponent(String(format: "p%02d.png", n)))
}
print("pages: \(doc.pageCount)")
