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

    public func agents() async throws -> [HubAgent] {
        try await send(path: "/api/v1/agents", method: "GET")
    }

    public func enabledModels(scope: String? = nil) async throws -> [HubEnabledModel] {
        var path = "/api/v1/models"
        if let scope, !scope.isEmpty {
            path += "?scope=\(Self.queryValue(scope))"
        }
        return try await send(path: path, method: "GET")
    }

    public func createProject(name: String, directory: String = "") async throws -> HubProject {
        let request = HubCreateProjectRequest(name: name, directory: directory)
        return try await send(
            path: "/api/v1/projects",
            method: "POST",
            body: jsonObject(request)
        )
    }

    public func updateProject(projectId: String, name: String = "", directory: String = "") async throws -> HubProject {
        let request = HubUpdateProjectRequest(name: name, directory: directory)
        return try await send(
            path: "/api/v1/projects/\(Self.pathSegment(projectId))",
            method: "PATCH",
            body: jsonObject(request)
        )
    }

    public func deleteProject(projectId: String) async throws {
        let _: HubStatusResponse = try await send(
            path: "/api/v1/projects/\(Self.pathSegment(projectId))",
            method: "DELETE"
        )
    }

    public func sessions(projectId: String, archived: Bool = false) async throws -> [HubSession] {
        let query = archived ? "?archived=true" : ""
        return try await send(
            path: "/api/v1/projects/\(Self.pathSegment(projectId))/sessions\(query)",
            method: "GET"
        )
    }

    public func createSession(_ request: HubCreateSessionRequest) async throws -> HubSession {
        try await send(path: "/api/v1/sessions", method: "POST", body: jsonObject(request))
    }

    public func createSession(
        content: String,
        projectId: String,
        agentId: String,
        modelId: String = "",
        title: String = "",
        planMode: Bool = false,
        attachments: [HubImageAttachment] = []
    ) async throws -> HubSession {
        try await createSession(
            HubCreateSessionRequest(
                content: content,
                projectId: projectId,
                agentId: agentId,
                modelId: modelId,
                title: title,
                planMode: planMode,
                attachments: attachments
            )
        )
    }

    public func updateSession(sessionId: String, request: HubUpdateSessionRequest) async throws -> HubSession {
        try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))",
            method: "PATCH",
            body: jsonObject(request)
        )
    }

    public func updateSession(
        sessionId: String,
        title: String? = nil,
        projectId: String? = nil,
        status: String? = nil,
        modelId: String? = nil,
        agentId: String? = nil,
        planMode: Bool? = nil
    ) async throws -> HubSession {
        try await updateSession(
            sessionId: sessionId,
            request: HubUpdateSessionRequest(
                title: title,
                projectId: projectId,
                status: status,
                modelId: modelId,
                agentId: agentId,
                planMode: planMode
            )
        )
    }

    public func archiveSession(sessionId: String) async throws -> HubSession {
        try await setSessionArchived(sessionId: sessionId, archived: true)
    }

    public func setSessionArchived(sessionId: String, archived: Bool) async throws -> HubSession {
        try await updateSession(sessionId: sessionId, request: HubUpdateSessionRequest(archived: archived))
    }

    public func deleteSession(sessionId: String) async throws {
        let _: HubStatusResponse = try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))",
            method: "DELETE"
        )
    }

    public func sessionActivity() async throws -> [HubSessionActivity] {
        try await send(path: "/api/v1/sessions/activity", method: "GET")
    }

    public func turns(sessionId: String) async throws -> [HubTurn] {
        try await send(path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/turns", method: "GET")
    }

    public func sendMessage(
        sessionId: String,
        text: String,
        agentId: String? = nil,
        modelId: String? = nil,
        attachments: [HubImageAttachment]? = nil
    ) async throws -> String {
        struct Reply: Decodable { var turnId: String? }
        let request = HubSendMessageRequest(
            userInput: text,
            agentId: agentId,
            modelId: modelId,
            attachments: attachments
        )
        let reply: Reply = try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/turns",
            method: "POST",
            body: jsonObject(request)
        )
        return reply.turnId ?? ""
    }

    public func pendingMessages(sessionId: String) async throws -> [HubPendingMessage] {
        try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/pending",
            method: "GET"
        )
    }

    public func enqueuePending(
        sessionId: String,
        content: String,
        agentId: String = "",
        modelId: String = "",
        attachments: [HubImageAttachment] = []
    ) async throws -> HubPendingMessage {
        let request = HubEnqueuePendingRequest(
            content: content,
            attachments: attachments,
            agentId: agentId,
            modelId: modelId
        )
        return try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/pending",
            method: "POST",
            body: jsonObject(request)
        )
    }

    public func deletePending(sessionId: String, pendingId: String) async throws {
        let _: HubStatusResponse = try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/pending/\(Self.pathSegment(pendingId))",
            method: "DELETE"
        )
    }

    public func steerPending(sessionId: String, pendingId: String) async throws -> HubPendingMessage {
        let response: HubPendingSteerResponse = try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/pending/\(Self.pathSegment(pendingId))/steer",
            method: "POST"
        )
        return response.pending
    }

    public func sessionUsage(sessionId: String) async throws -> HubUsageBreakdown {
        try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/usage",
            method: "GET"
        )
    }

    public func projectFiles(projectId: String, path: String = "") async throws -> [HubFileNode] {
        var requestPath = "/api/v1/projects/\(Self.pathSegment(projectId))/files"
        if !path.isEmpty {
            requestPath += "?path=\(Self.queryValue(path))"
        }
        return try await send(path: requestPath, method: "GET")
    }

    public func projectFileContent(projectId: String, path: String) async throws -> HubFileContent {
        try await send(
            path: "/api/v1/projects/\(Self.pathSegment(projectId))/files/content?path=\(Self.queryValue(path))",
            method: "GET"
        )
    }

    public func writeProjectFile(projectId: String, path: String, content: String) async throws {
        let _: HubStatusResponse = try await send(
            path: "/api/v1/projects/\(Self.pathSegment(projectId))/files/content",
            method: "PUT",
            body: ["path": path, "content": content, "binary": false]
        )
    }

    public func sessionFileChanges(
        sessionId: String,
        turnId: String? = nil,
        afterSeq: Int64 = 0
    ) async throws -> [HubFileChange] {
        var query = ["afterSeq=\(afterSeq)"]
        if let turnId, !turnId.isEmpty {
            query.append("turnId=\(Self.queryValue(turnId))")
        }
        let response: HubFileChangesResponse = try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/file-changes?\(query.joined(separator: "&"))",
            method: "GET"
        )
        return response.changes ?? []
    }

    public func memories(
        projectId: String? = nil,
        agentId: String? = nil,
        allAgents: Bool = false
    ) async throws -> [HubMemory] {
        var query: [String] = []
        if let projectId, !projectId.isEmpty {
            query.append("projectId=\(Self.queryValue(projectId))")
        }
        if let agentId, !agentId.isEmpty {
            query.append("agentId=\(Self.queryValue(agentId))")
        }
        if allAgents {
            query.append("allAgents=true")
        }
        let suffix = query.isEmpty ? "" : "?\(query.joined(separator: "&"))"
        return try await send(path: "/api/v1/memories\(suffix)", method: "GET")
    }

    public func deleteMemory(scope: String, scopeId: String = "", key: String) async throws {
        let query = [
            "scope=\(Self.queryValue(scope))",
            "scopeId=\(Self.queryValue(scopeId))",
            "key=\(Self.queryValue(key))",
        ].joined(separator: "&")
        let _: HubStatusResponse = try await send(
            path: "/api/v1/memories?\(query)",
            method: "DELETE"
        )
    }

    public func deleteMemory(_ memory: HubMemory) async throws {
        try await deleteMemory(scope: memory.scope, scopeId: memory.scopeId, key: memory.key)
    }

    public func skills(projectId: String? = nil) async throws -> [HubSkill] {
        var path = "/api/v1/skills"
        if let projectId, !projectId.isEmpty {
            path += "?project_id=\(Self.queryValue(projectId))"
        }
        return try await send(path: path, method: "GET")
    }

    public enum TurnAction: String, Sendable {
        case pause, resume, retry
    }

    public func controlTurn(sessionId: String, turnId: String, action: TurnAction) async throws {
        struct Reply: Decodable { var requested: Bool? }
        let reply: Reply = try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/turns/\(Self.pathSegment(turnId))/\(action.rawValue)",
            method: "POST"
        )
        if reply.requested == false {
            throw NSError(domain: "DanmoHubClient", code: 409, userInfo: [
                NSLocalizedDescriptionKey: "任务状态已变化，请刷新会话。"
            ])
        }
    }

    public func cancelTurn(sessionId: String, turnId: String) async throws {
        struct Reply: Decodable { var status: String? }
        let _: Reply = try await send(
            path: "/api/v1/sessions/\(Self.pathSegment(sessionId))/turns/\(Self.pathSegment(turnId))",
            method: "DELETE"
        )
    }

    public func decide(approvalId: String, approved: Bool, scope: String) async throws {
        struct Reply: Decodable { var status: String? }
        let _: Reply = try await send(
            path: "/api/v1/approvals/\(Self.pathSegment(approvalId))/decide",
            method: "POST",
            body: ["approved": approved, "scope": scope]
        )
    }

    public func resolveAsk(askId: String, answer: String) async throws {
        struct Reply: Decodable { var status: String? }
        let _: Reply = try await send(
            path: "/api/v1/asks/\(Self.pathSegment(askId))/resolve",
            method: "POST",
            body: ["answer": answer]
        )
    }

    public func timeline(sessionId: String, after: String?) async throws -> TimelinePage {
        var path = "/api/v2/sessions/\(Self.pathSegment(sessionId))/timeline?limit=200"
        if let after, !after.isEmpty {
            path += "&after=\(Self.queryValue(after))"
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
                    var path = "/api/v2/sessions/\(Self.pathSegment(sessionId))/timeline/stream"
                    if let after, !after.isEmpty {
                        path += "?after=\(Self.queryValue(after))"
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

    private static func pathSegment(_ value: String) -> String {
        value.addingPercentEncoding(withAllowedCharacters: unreserved) ?? value
    }

    private static func queryValue(_ value: String) -> String {
        value.addingPercentEncoding(withAllowedCharacters: unreserved) ?? value
    }

    private static let unreserved = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-._~"))

    private func jsonObject<T: Encodable>(_ value: T) throws -> [String: Any] {
        let data = try JSONEncoder().encode(value)
        guard let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw HubClientError.transport("无法编码请求")
        }
        return object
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
