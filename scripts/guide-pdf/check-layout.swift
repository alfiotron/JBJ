// Prints, for each page of a PDF, its last line of body text (the footer excluded), so a
// heading left alone at the bottom of a page can be spotted:  swift check-layout.swift in.pdf
import PDFKit
guard CommandLine.arguments.count > 1, let doc = PDFDocument(url: URL(fileURLWithPath: CommandLine.arguments[1])) else { exit(2) }
for i in 0..<doc.pageCount {
    let lines = (doc.page(at: i)?.string ?? "").split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    // the last two lines are the footer (title and n / N)
    let body = lines.filter { !$0.hasPrefix("JBJ · ") && $0.range(of: #"^\d+ / \d+$"#, options: .regularExpression) == nil }
    print("\(i + 1)\t\(body.last ?? "")")
}
