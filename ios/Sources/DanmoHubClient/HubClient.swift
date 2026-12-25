import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

public struct HubClient: Sendable {
    public var baseURL: URL
    public var token: String?
    public var session: URLSession

    public init(baseURL: URL, token: String? = nil, session: URLSession = .shared) {
        self.baseURL = baseURL
        self.token = token
        self.session = session
    }

    public func exchange(code: String) async throws -> PairExchange {
        try await send(
            path: "/v1/pair/exchange",
            method: "POST",
            body: ["code": code.trimmingCharacters(in: .whitespacesAndNewlines)],
            authorized: false
        )
    }

    public func projects() async throws -> [HubProject] {
        try await send(path: "/api/v1/projects", method: "GET")
    }

    public func sessions(projectId: String) async throws -> [HubSession] {
        let encoded = projectId.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? projectId
        return try await send(path: "/api/v1/projects/\(encoded)/sessions", method: "GET")
    }

    public func createSession(projectId: String, title: String) async throws -> HubSession {
        try await send(
            path: "/api/v1/sessions",
            method: "POST",
            body: ["projectId": projectId, "title": title, "content": title]
        )
    }

    public func turns(sessionId: String) async throws -> [HubTurn] {
        try await send(path: "/api/v1/sessions/\(sessionId)/turns", method: "GET")
    }

    public func sendMessage(sessionId: String, text: String) async throws -> String {
        struct Reply: Decodable { var turnId: String? }
        let reply: Reply = try await send(
            path: "/api/v1/sessions/\(sessionId)/turns",
            method: "POST",
            body: ["userInput": text]
        )
        return reply.turnId ?? ""
    }

    public func cancelTurn(sessionId: String, turnId: String) async throws {
        struct Reply: Decodable { var status: String? }
        let _: Reply = try await send(
            path: "/api/v1/sessions/\(sessionId)/turns/\(turnId)",
            method: "DELETE"
        )
    }

    public func decide(approvalId: String, approved: Bool, scope: String) async throws {
        struct Reply: Decodable { var status: String? }
        let _: Reply = try await send(
            path: "/api/v1/approvals/\(approvalId)/decide",
            method: "POST",
            body: ["approved": approved, "scope": scope]
        )
    }

    public func resolveAsk(askId: String, answer: String) async throws {
        struct Reply: Decodable { var status: String? }
        let _: Reply = try await send(
            path: "/api/v1/asks/\(askId)/resolve",
            method: "POST",
            body: ["answer": answer]
        )
    }

    public func timeline(sessionId: String, after: String?) async throws -> TimelinePage {
        var path = "/api/v2/sessions/\(sessionId)/timeline?limit=200"
        if let after, !after.isEmpty {
            path += "&after=\(after)"
        } else {
            path += "&after=0"
        }
        return try await send(path: path, method: "GET")
    }

    /// Loads every newer page so the phone opens with the full transcript.
    public func fullTimeline(sessionId: String) async throws -> [TimelineItem] {
        var items: [TimelineItem] = []
        var after: String? = "0"
        for _ in 0..<40 {
            let page = try await timeline(sessionId: sessionId, after: after)
            items.append(contentsOf: page.items)
            guard page.page?.hasNewer == true, let next = page.page?.newerCursor ?? page.items.last?.cursor, next != after else {
                break
            }
            after = next
        }
        return items
    }

    public func stream(sessionId: String, after: String?) -> AsyncThrowingStream<TimelineItem, Error> {
        AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    var path = "/api/v2/sessions/\(sessionId)/timeline/stream"
                    if let after, !after.isEmpty {
                        path += "?after=\(after)"
                    }
                    var request = try makeRequest(path: path, method: "GET", body: nil, authorized: true)
                    request.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                    #if canImport(FoundationNetworking)
                    continuation.finish(throwing: HubClientError.transport("当前平台不支持 SSE"))
                    return
                    #else
                    let (bytes, response) = try await session.bytes(for: request)
                    try Self.check(response: response, data: nil)
                    var parser = SSEParser()
                    var pending = Data()
                    for try await byte in bytes {
                        if Task.isCancelled { break }
                        pending.append(byte)
                        guard byte == UInt8(ascii: "\n") else { continue }
                        let chunk = String(decoding: pending, as: UTF8.self)
                        pending.removeAll(keepingCapacity: true)
                        for event in parser.push(chunk) {
                            if event.event == "resync" {
                                throw HubClientError.transport("时间线需要重新同步")
                            }
                            guard event.event == "timeline" || event.event == "message" else { continue }
                            let item = try JSONDecoder().decode(TimelineItem.self, from: Data(event.data.utf8))
                            continuation.yield(item)
                        }
                    }
                    continuation.finish()
                    #endif
                } catch {
                    continuation.finish(throwing: Self.map(error))
                }
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    private func send<T: Decodable>(
        path: String,
        method: String,
        body: [String: Any]? = nil,
        authorized: Bool = true
    ) async throws -> T {
        let request = try makeRequest(path: path, method: method, body: body, authorized: authorized)
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await session.data(for: request)
        } catch {
            throw HubClientError.transport(error.localizedDescription)
        }
        try Self.check(response: response, data: data)
        if T.self == Empty.self {
            return Empty() as! T
        }
        do {
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            throw HubClientError.decoding("无法解析服务器响应")
        }
    }

    private func makeRequest(path: String, method: String, body: [String: Any]?, authorized: Bool) throws -> URLRequest {
        guard let url = URL(string: path, relativeTo: baseURL)?.absoluteURL else {
            throw HubClientError.invalidURL
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if authorized, let token, !token.isEmpty {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        if let body {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
        }
        return request
    }

    static func check(response: URLResponse, data: Data?) throws {
        guard let http = response as? HTTPURLResponse else { return }
        if (200..<300).contains(http.statusCode) { return }
        let message = data.flatMap { try? JSONDecoder().decode(HubAPIErrorBody.self, from: $0) }?.error
        switch http.statusCode {
        case 401:
            throw HubClientError.unauthorized
        case 503 where message == "device_offline" || message == nil:
            throw HubClientError.deviceOffline
        default:
            throw HubClientError.http(http.statusCode, message ?? "HTTP \(http.statusCode)")
        }
    }

    static func map(_ error: Error) -> Error {
        if error is HubClientError { return error }
        return HubClientError.transport(error.localizedDescription)
    }
}

private struct Empty: Decodable {}
