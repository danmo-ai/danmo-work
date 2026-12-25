import Foundation

public struct SSEEvent: Equatable, Sendable {
    public var event: String
    public var id: String?
    public var data: String

    public init(event: String = "message", id: String? = nil, data: String) {
        self.event = event
        self.id = id
        self.data = data
    }
}

/// Incremental `text/event-stream` parser. Feed decoded text; complete events come back.
public struct SSEParser: Sendable {
    private var buffer = ""

    public init() {}

    public mutating func push(_ chunk: String) -> [SSEEvent] {
        buffer += chunk.replacingOccurrences(of: "\r\n", with: "\n")
        var events: [SSEEvent] = []
        while let range = buffer.range(of: "\n\n") {
            let raw = String(buffer[..<range.lowerBound])
            buffer.removeSubrange(..<range.upperBound)
            if let event = Self.parseBlock(raw) {
                events.append(event)
            }
        }
        return events
    }

    public static func parseBlock(_ raw: String) -> SSEEvent? {
        var event = "message"
        var id: String?
        var dataLines: [String] = []
        for line in raw.split(separator: "\n", omittingEmptySubsequences: false) {
            if line.hasPrefix(":") { continue }
            if line.hasPrefix("event:") {
                event = String(line.dropFirst(6)).trimmingCharacters(in: .whitespaces)
            } else if line.hasPrefix("id:") {
                id = String(line.dropFirst(3)).trimmingCharacters(in: .whitespaces)
            } else if line.hasPrefix("data:") {
                dataLines.append(String(line.dropFirst(5)).trimmingCharacters(in: .whitespaces))
            }
        }
        guard !dataLines.isEmpty else { return nil }
        return SSEEvent(event: event, id: id, data: dataLines.joined(separator: "\n"))
    }
}
