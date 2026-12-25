import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

/// Streaming-friendly Markdown with fenced code kept out of Text's inline
/// layout, so long lines scroll instead of forcing the transcript sideways.
struct MarkdownContentView: View {
    let text: String

    private var segments: [MarkdownSegment] { MarkdownSegment.parse(text) }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ForEach(segments) { segment in
                if let language = segment.language {
                    CodeBlockView(code: segment.text, language: language)
                } else {
                    MarkdownProseView(text: segment.text)
                }
            }
        }
    }
}

struct CodeBlockView: View {
    let code: String
    var language: String = ""
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language.isEmpty ? "代码" : language)
                    .font(.caption2.weight(.medium))
                    .foregroundStyle(.secondary)
                Spacer()
                Button {
                    #if canImport(UIKit)
                    UIPasteboard.general.string = code
                    #endif
                    copied = true
                    Task {
                        try? await Task.sleep(for: .seconds(1.5))
                        copied = false
                    }
                } label: {
                    Label(copied ? "已复制" : "复制", systemImage: copied ? "checkmark" : "doc.on.doc")
                        .labelStyle(.iconOnly)
                        .frame(width: 32, height: 32)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(copied ? "已复制" : "复制代码")
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 4)

            Divider().opacity(0.4)
            ScrollView(.horizontal) {
                Text(code)
                    .font(.caption.monospaced())
                    .textSelection(.enabled)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .background(Color.secondary.opacity(0.09), in: .rect(cornerRadius: 10, style: .continuous))
    }
}


private struct MarkdownProseView: View {
    let text: String

    private var lines: [String] {
        text.components(separatedBy: .newlines).filter { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                let trimmed = line.trimmingCharacters(in: .whitespaces)
                if trimmed.hasPrefix("- ") {
                    MarkdownLine(text: String(trimmed.dropFirst(2)), marker: "•")
                } else if trimmed.hasPrefix("### ") {
                    MarkdownLine(text: String(trimmed.dropFirst(4)))
                        .font(.headline)
                } else if trimmed.hasPrefix("## ") {
                    MarkdownLine(text: String(trimmed.dropFirst(3)))
                        .font(.title3.bold())
                } else if trimmed.hasPrefix("# ") {
                    MarkdownLine(text: String(trimmed.dropFirst(2)))
                        .font(.title2.bold())
                } else if let end = trimmed.firstIndex(of: " "),
                          trimmed[..<end].allSatisfy({ $0.isNumber || $0 == "." }),
                          trimmed[..<end].contains(".") {
                    MarkdownLine(text: String(trimmed[end...]).trimmingCharacters(in: .whitespaces),
                                 marker: String(trimmed[..<end]))
                } else {
                    MarkdownLine(text: line)
                }
            }
        }
    }
}

private struct MarkdownLine: View {
    let text: String
    var marker: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 7) {
            if let marker { Text(marker).foregroundStyle(.secondary) }
            if let attributed = try? AttributedString(markdown: text) {
                Text(attributed).textSelection(.enabled)
            } else {
                Text(text).textSelection(.enabled)
            }
            Spacer(minLength: 0)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct MarkdownSegment: Identifiable {
    let id: Int
    let text: String
    let language: String?

    static func parse(_ markdown: String) -> [MarkdownSegment] {
        var result: [MarkdownSegment] = []
        var prose: [String] = []
        var code: [String] = []
        var language: String?
        var insideCode = false

        func flushProse() {
            let value = prose.joined(separator: "\n").trimmingCharacters(in: .newlines)
            if !value.isEmpty { result.append(MarkdownSegment(id: result.count, text: value, language: nil)) }
            prose.removeAll()
        }

        for line in markdown.components(separatedBy: .newlines) {
            if line.trimmingCharacters(in: .whitespaces).hasPrefix("```") {
                if insideCode {
                    result.append(MarkdownSegment(
                        id: result.count,
                        text: code.joined(separator: "\n"),
                        language: language ?? ""
                    ))
                    code.removeAll()
                    language = nil
                    insideCode = false
                } else {
                    flushProse()
                    language = String(line.drop(while: { $0 == "`" }).drop(while: { $0 == " " }))
                    insideCode = true
                }
            } else if insideCode {
                code.append(line)
            } else {
                prose.append(line)
            }
        }
        if insideCode {
            result.append(MarkdownSegment(id: result.count, text: code.joined(separator: "\n"), language: language ?? ""))
        } else {
            flushProse()
        }
        return result
    }
}
