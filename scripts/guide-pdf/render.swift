// Prints an HTML file to an A4 PDF with WebKit (the engine of Safari) and finds the page of
// every heading; with --final also stamps the footer (page numbers) and the PDF bookmarks.
//   swift render.swift <in.html> <out.pdf> <headings.json> <pages.json> <read-access-dir>
//                      [--final]      (env JBJ_PDF_FOOTER, JBJ_PDF_TITLE: footer and title)
// Every page of the result is A4 (595.28 × 841.89 pt).
// headings.json: [{"level":1|2,"title":"…"}] in reading order (written by build.mjs);
// pages.json is written: the page number (1 = cover) of each heading.
import AppKit
import PDFKit
import WebKit

let args = CommandLine.arguments
guard args.count >= 6 else {
    FileHandle.standardError.write("usage: render.swift in.html out.pdf headings.json pages.json root [--final]\n".data(using: .utf8)!)
    exit(2)
}
let input = URL(fileURLWithPath: args[1])
let output = URL(fileURLWithPath: args[2])
let headingsURL = URL(fileURLWithPath: args[3])
let pagesURL = URL(fileURLWithPath: args[4])
let root = URL(fileURLWithPath: args[5], isDirectory: true)
let final = args.contains("--final")
// footer and document title come from the environment (the swift driver would take options
// such as --title for itself)
let footerText = ProcessInfo.processInfo.environment["JBJ_PDF_FOOTER"] ?? "JBJ"
let docTitle = ProcessInfo.processInfo.environment["JBJ_PDF_TITLE"] ?? "JBJ"

struct Heading: Decodable { let level: Int; let title: String }
let headings = (try? JSONDecoder().decode([Heading].self, from: Data(contentsOf: headingsURL))) ?? []

// A4 in points; the page margins (the same as @page in the HTML, which WebKit follows)
let pageW: CGFloat = 595.28, pageH: CGFloat = 841.89
let marginX: CGFloat = 58, marginTop: CGFloat = 52, marginBottom: CGFloat = 64

let app = NSApplication.shared
app.setActivationPolicy(.prohibited)

final class Loader: NSObject, WKNavigationDelegate {
    let done: (WKWebView) -> Void
    init(done: @escaping (WKWebView) -> Void) { self.done = done }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        // let images decode and the layout settle
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { self.done(webView) }
    }
    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { fail("load failed: \(error)") }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) { fail("load failed: \(error)") }
}

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
    exit(1)
}

let config = WKWebViewConfiguration()
config.websiteDataStore = .nonPersistent()
let web = WKWebView(frame: NSRect(x: 0, y: 0, width: pageW - 2 * marginX, height: 900), configuration: config)
let window = NSWindow(contentRect: web.frame, styleMask: [.borderless], backing: .buffered, defer: false)
window.contentView = web
let raw = output.deletingPathExtension().appendingPathExtension("raw.pdf")
try? FileManager.default.removeItem(at: raw)

let loader = Loader { web in
    let info = NSPrintInfo()
    info.paperSize = NSSize(width: pageW, height: pageH)
    info.topMargin = marginTop
    info.bottomMargin = marginBottom
    info.leftMargin = marginX
    info.rightMargin = marginX
    info.horizontalPagination = .fit
    info.verticalPagination = .automatic
    info.isHorizontallyCentered = false
    info.isVerticallyCentered = false
    info.jobDisposition = .save
    info.dictionary()[NSPrintInfo.AttributeKey.jobSavingURL] = raw
    let op = web.printOperation(with: info)
    op.showsPrintPanel = false
    op.showsProgressPanel = false
    op.view?.frame = web.bounds
    op.runModal(for: window, delegate: nil, didRun: nil, contextInfo: nil)
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { finish() }
}
web.navigationDelegate = loader
web.loadFileURL(input, allowingReadAccessTo: root)

/// Text of a page with collapsed spaces (line breaks inside a heading do not matter).
func norm(_ s: String) -> String {
    s.replacingOccurrences(of: "\u{00AD}", with: "").split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
}

func finish() {
    // the print job writes the file in the background: wait until it is complete
    var doc: PDFDocument?
    var lastSize = -1
    for _ in 0..<600 {
        RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        let size = (try? FileManager.default.attributesOfItem(atPath: raw.path)[.size] as? Int) ?? -1
        if size > 0 && size == lastSize, let d = PDFDocument(url: raw), d.pageCount > 0 { doc = d; break }
        lastSize = size
    }
    guard let doc else { fail("WebKit produced no PDF") }
    let texts = (0..<doc.pageCount).map { norm(doc.page(at: $0)?.string ?? "") }

    // the body starts at the invisible marker written by build.mjs (the index lists every title too)
    var pages: [Int] = []
    if !headings.isEmpty {
        var cursor = texts.firstIndex(where: { $0.contains("JBJBODYSTART") }) ?? 0
        for h in headings {
            let t = norm(h.title)
            if let found = (cursor..<texts.count).first(where: { texts[$0].contains(t) }) { cursor = found }
            pages.append(cursor + 1)
        }
    }
    try? JSONEncoder().encode(pages).write(to: pagesURL)

    if !final {
        try? FileManager.default.removeItem(at: raw)
        print("pass 1: \(doc.pageCount) pages")
        exit(0)
    }

    // footer on every page but the cover, then the bookmarks
    let stamped = NSMutableData()
    var box = CGRect(x: 0, y: 0, width: pageW, height: pageH)
    guard let consumer = CGDataConsumer(data: stamped as CFMutableData),
          let ctx = CGContext(consumer: consumer, mediaBox: &box, [kCGPDFContextTitle: docTitle, kCGPDFContextAuthor: "Alberto Galloni", kCGPDFContextCreator: "JBJ"] as CFDictionary),
          let src = CGPDFDocument(raw as CFURL) else { fail("cannot stamp the PDF") }
    let total = src.numberOfPages
    let font = NSFont.systemFont(ofSize: 7.5)
    let grey = NSColor(calibratedWhite: 0.45, alpha: 1)
    for i in 1...total {
        guard let page = src.page(at: i) else { continue }
        // always A4: a page WebKit laid out at another size is scaled into it
        var a4 = CGRect(x: 0, y: 0, width: pageW, height: pageH)
        ctx.beginPage(mediaBox: &a4)
        let src = page.getBoxRect(.mediaBox)
        ctx.saveGState()
        if abs(src.width - pageW) > 0.5 || abs(src.height - pageH) > 0.5 {
            let k = min(pageW / src.width, pageH / src.height)
            ctx.scaleBy(x: k, y: k)
        }
        ctx.translateBy(x: -src.minX, y: -src.minY)
        ctx.drawPDFPage(page)
        ctx.restoreGState()
        if i > 1 {
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
            let attrs: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: grey]
            let y: CGFloat = 30
            NSAttributedString(string: footerText, attributes: attrs).draw(at: NSPoint(x: marginX, y: y))
            let num = NSAttributedString(string: "\(i) / \(total)", attributes: attrs)
            num.draw(at: NSPoint(x: pageW - marginX - num.size().width, y: y))
            ctx.setStrokeColor(NSColor(calibratedWhite: 0.82, alpha: 1).cgColor)
            ctx.setLineWidth(0.5)
            ctx.move(to: CGPoint(x: marginX, y: y + 14))
            ctx.addLine(to: CGPoint(x: pageW - marginX, y: y + 14))
            ctx.strokePath()
            NSGraphicsContext.restoreGraphicsState()
        }
        ctx.endPage()
    }
    ctx.closePDF()

    guard let out = PDFDocument(data: stamped as Data) else { fail("cannot reopen the stamped PDF") }
    let outline = PDFOutline()
    var chapter: PDFOutline?
    for (h, p) in zip(headings, pages) {
        guard let page = out.page(at: p - 1) else { continue }
        let item = PDFOutline()
        item.label = h.title
        item.destination = PDFDestination(page: page, at: NSPoint(x: 0, y: pageH))
        if h.level == 1 || chapter == nil {
            outline.insertChild(item, at: outline.numberOfChildren)
            chapter = item
        } else {
            chapter!.insertChild(item, at: chapter!.numberOfChildren)
        }
    }
    out.outlineRoot = outline
    out.documentAttributes = [PDFDocumentAttribute.titleAttribute: docTitle, PDFDocumentAttribute.authorAttribute: "Alberto Galloni"]
    guard out.write(to: output) else { fail("cannot write \(output.path)") }
    // PDFKit puts a US Letter default in the root page tree (every page overrides it with its own
    // A4 box): make that A4 too, same length so the cross-reference offsets stay valid
    if var bytes = try? Data(contentsOf: output) {
        let letter = Data("/MediaBox [0 0 612 792]".utf8), a4 = Data("/MediaBox [0 0 595 842]".utf8)
        var from = bytes.startIndex
        while let r = bytes.range(of: letter, in: from..<bytes.endIndex) {
            bytes.replaceSubrange(r, with: a4)
            from = r.upperBound
        }
        try? bytes.write(to: output)
    }
    try? FileManager.default.removeItem(at: raw)
    print("final: \(total) pages, \(pages.count) bookmarks")
    exit(0)
}

app.run()
