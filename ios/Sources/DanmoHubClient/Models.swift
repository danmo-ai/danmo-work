import Foundation

public struct PairExchange: Codable, Equatable, Sendable {
    public var token: String
    public var deviceId: String

    enum CodingKeys: String, CodingKey {
        case token
        case deviceId = "device_id"
    }
}

public struct HubProject: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var directory: String?
    public var createdAt: String?
    public var updatedAt: String?

    public init(
        id: String,
        name: String,
        directory: String? = nil,
        createdAt: String? = nil,
        updatedAt: String? = nil
    ) {
        self.id = id
        self.name = name
        self.directory = directory
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }
}

public struct HubSession: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var title: String?
    public var content: String?
    public var status: String?
    public var projectId: String?
    public var agentId: String?
    public var modelId: String?
    public var planMode: Bool?
    public var createdAt: String?
    public var updatedAt: String?

    public init(
        id: String,
        title: String? = nil,
        content: String? = nil,
        status: String? = nil,
        projectId: String? = nil,
        agentId: String? = nil,
        modelId: String? = nil,
        planMode: Bool? = nil,
        createdAt: String? = nil,
        updatedAt: String? = nil
    ) {
        self.id = id
        self.title = title
        self.content = content
        self.status = status
        self.projectId = projectId
        self.agentId = agentId
        self.modelId = modelId
        self.planMode = planMode
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public var displayTitle: String {
        let text = (title ?? content ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { return "未命名任务" }
        return text.count > 40 ? String(text.prefix(40)) : text
    }
}

public struct HubTurn: Codable, Equatable, Identifiable, Sendable {
    public var nested: Bool?
    public var id: String
    public var sessionId: String?
    public var status: String?
    public var goal: String?
}

public struct TimelineBlock: Codable, Equatable, Sendable {
    public var key: String?
    public var type: String
    public var text: String?
}

public struct TimelineItem: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var cursor: String
    public var sessionId: String
    public var runId: String?
    public var turnId: String?
    public var type: String
    public var occurredAt: UInt64?
    public var blocks: [TimelineBlock]?
    public var payload: JSONValue?

    public init(
        id: String,
        cursor: String,
        sessionId: String = "",
        runId: String? = nil,
        turnId: String? = nil,
        type: String,
        occurredAt: UInt64? = nil,
        blocks: [TimelineBlock]? = nil,
        payload: JSONValue? = nil
    ) {
        self.id = id
        self.cursor = cursor
        self.sessionId = sessionId
        self.runId = runId
        self.turnId = turnId
        self.type = type
        self.occurredAt = occurredAt
        self.blocks = blocks
        self.payload = payload
    }
}

public struct TimelinePageInfo: Codable, Equatable, Sendable {
    public var hasOlder: Bool?
    public var hasNewer: Bool?
    public var olderCursor: String?
    public var newerCursor: String?
}

public struct TimelinePage: Codable, Equatable, Sendable {
    public var items: [TimelineItem]
    public var page: TimelinePageInfo?
    public var syncCursor: String?
}

public struct HubAPIErrorBody: Codable, Sendable {
    public var error: String?
}

public enum HubClientError: Error, Equatable, LocalizedError, Sendable {
    case invalidURL
    case unauthorized
    case deviceOffline
    case http(Int, String)
    case decoding(String)
    case transport(String)

    public var errorDescription: String? {
        switch self {
        case .invalidURL:
            return "Hub 地址无效"
        case .unauthorized:
            return "配对已失效，请重新配对"
        case .deviceOffline:
            return "电脑离线"
        case .http(_, let message):
            return message
        case .decoding(let message):
            return message
        case .transport(let message):
            return message
        }
    }
}
