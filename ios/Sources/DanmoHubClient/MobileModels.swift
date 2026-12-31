import Foundation

public struct HubImageAttachment: Codable, Equatable, Sendable {
    public var type: String
    public var name: String
    public var mimeType: String
    public var data: String

    public init(type: String = "image", name: String, mimeType: String, data: String) {
        self.type = type
        self.name = name
        self.mimeType = mimeType
        self.data = data
    }
}

public struct HubAgentToolBinding: Codable, Equatable, Sendable {
    public var toolId: String
    public var mcpServer: String?
    public var riskLevel: String

    public init(toolId: String, mcpServer: String? = nil, riskLevel: String) {
        self.toolId = toolId
        self.mcpServer = mcpServer
        self.riskLevel = riskLevel
    }
}

public struct HubAgent: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var description: String
    public var persona: String
    public var mode: String
    public var systemPrompt: String
    public var category: String?
    public var steps: Int64
    public var skillIds: [String]?
    public var tools: [HubAgentToolBinding]?
    public var mcpServers: [String]?
    public var knowledgeIds: [String]?
    public var canDelegate: Bool
    public var source: String?
    public var builtin: Bool
    public var marketSource: String?

    public init(
        id: String,
        name: String,
        description: String = "",
        persona: String = "",
        mode: String = "",
        systemPrompt: String = "",
        category: String? = nil,
        steps: Int64 = 0,
        skillIds: [String]? = nil,
        tools: [HubAgentToolBinding]? = nil,
        mcpServers: [String]? = nil,
        knowledgeIds: [String]? = nil,
        canDelegate: Bool = false,
        source: String? = nil,
        builtin: Bool = false,
        marketSource: String? = nil
    ) {
        self.id = id
        self.name = name
        self.description = description
        self.persona = persona
        self.mode = mode
        self.systemPrompt = systemPrompt
        self.category = category
        self.steps = steps
        self.skillIds = skillIds
        self.tools = tools
        self.mcpServers = mcpServers
        self.knowledgeIds = knowledgeIds
        self.canDelegate = canDelegate
        self.source = source
        self.builtin = builtin
        self.marketSource = marketSource
    }
}

public struct HubReasoningConfig: Codable, Equatable, Sendable {
    public var enabled: Bool?
    public var effort: String?
    public var budgetTokens: UInt64?

    public init(enabled: Bool? = nil, effort: String? = nil, budgetTokens: UInt64? = nil) {
        self.enabled = enabled
        self.effort = effort
        self.budgetTokens = budgetTokens
    }
}

public struct HubGenerationOptions: Codable, Equatable, Sendable {
    public var maxOutputTokens: UInt64?
    public var temperature: Double?
    public var topP: Double?
    public var frequencyPenalty: Double?
    public var presencePenalty: Double?
    public var stop: [String]?
    public var reasoning: HubReasoningConfig?

    public init(
        maxOutputTokens: UInt64? = nil,
        temperature: Double? = nil,
        topP: Double? = nil,
        frequencyPenalty: Double? = nil,
        presencePenalty: Double? = nil,
        stop: [String]? = nil,
        reasoning: HubReasoningConfig? = nil
    ) {
        self.maxOutputTokens = maxOutputTokens
        self.temperature = temperature
        self.topP = topP
        self.frequencyPenalty = frequencyPenalty
        self.presencePenalty = presencePenalty
        self.stop = stop
        self.reasoning = reasoning
    }
}

public struct HubEnabledModel: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var providerId: String
    public var catalogProviderId: String
    public var enabled: Bool
    public var availableEfforts: [String]
    public var vision: Bool
    public var protocolDialect: String
    public var contextWindow: UInt64
    public var maxInputTokens: UInt64
    public var maxOutputTokens: UInt64
    public var generation: HubGenerationOptions

    public init(
        id: String,
        name: String,
        providerId: String,
        catalogProviderId: String,
        enabled: Bool = true,
        availableEfforts: [String] = [],
        vision: Bool = false,
        protocolDialect: String = "",
        contextWindow: UInt64 = 0,
        maxInputTokens: UInt64 = 0,
        maxOutputTokens: UInt64 = 0,
        generation: HubGenerationOptions = HubGenerationOptions()
    ) {
        self.id = id
        self.name = name
        self.providerId = providerId
        self.catalogProviderId = catalogProviderId
        self.enabled = enabled
        self.availableEfforts = availableEfforts
        self.vision = vision
        self.protocolDialect = protocolDialect
        self.contextWindow = contextWindow
        self.maxInputTokens = maxInputTokens
        self.maxOutputTokens = maxOutputTokens
        self.generation = generation
    }
}

public struct HubCreateProjectRequest: Codable, Equatable, Sendable {
    public var name: String
    public var directory: String

    public init(name: String, directory: String = "") {
        self.name = name
        self.directory = directory
    }
}

public struct HubUpdateProjectRequest: Codable, Equatable, Sendable {
    public var name: String
    public var directory: String

    public init(name: String = "", directory: String = "") {
        self.name = name
        self.directory = directory
    }
}

public struct HubUpdateSessionRequest: Codable, Equatable, Sendable {
    public var title: String?
    public var projectId: String?
    public var status: String?
    public var archived: Bool?
    public var modelId: String?
    public var agentId: String?
    public var planMode: Bool?

    public init(
        title: String? = nil,
        projectId: String? = nil,
        status: String? = nil,
        archived: Bool? = nil,
        modelId: String? = nil,
        agentId: String? = nil,
        planMode: Bool? = nil
    ) {
        self.title = title
        self.projectId = projectId
        self.status = status
        self.archived = archived
        self.modelId = modelId
        self.agentId = agentId
        self.planMode = planMode
    }
}

public struct HubCreateSessionRequest: Codable, Equatable, Sendable {
    public var content: String
    public var projectId: String
    public var agentId: String
    public var modelId: String
    public var title: String
    public var planMode: Bool
    public var attachments: [HubImageAttachment]

    public init(
        content: String,
        projectId: String,
        agentId: String,
        modelId: String = "",
        title: String = "",
        planMode: Bool = false,
        attachments: [HubImageAttachment] = []
    ) {
        self.content = content
        self.projectId = projectId
        self.agentId = agentId
        self.modelId = modelId
        self.title = title
        self.planMode = planMode
        self.attachments = attachments
    }
}

public struct HubSendMessageRequest: Codable, Equatable, Sendable {
    public var userInput: String
    public var agentId: String?
    public var modelId: String?
    public var attachments: [HubImageAttachment]?

    public init(
        userInput: String,
        agentId: String? = nil,
        modelId: String? = nil,
        attachments: [HubImageAttachment]? = nil
    ) {
        self.userInput = userInput
        self.agentId = agentId
        self.modelId = modelId
        self.attachments = attachments
    }
}

public struct HubSessionActivity: Codable, Equatable, Identifiable, Sendable {
    public var sessionId: String
    public var state: String
    public var runningTurnId: String?
    public var pendingApprovalCount: Int64?

    public var id: String { sessionId }

    public init(
        sessionId: String,
        state: String,
        runningTurnId: String? = nil,
        pendingApprovalCount: Int64? = nil
    ) {
        self.sessionId = sessionId
        self.state = state
        self.runningTurnId = runningTurnId
        self.pendingApprovalCount = pendingApprovalCount
    }
}

public struct HubPendingMessage: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var sessionId: String
    public var content: String
    public var attachments: [HubImageAttachment]?
    public var position: Int64
    public var status: String
    public var agentId: String?
    public var modelId: String?
    public var createdAt: String
    public var updatedAt: String

    public init(
        id: String,
        sessionId: String,
        content: String,
        attachments: [HubImageAttachment]? = nil,
        position: Int64 = 0,
        status: String = "queued",
        agentId: String? = nil,
        modelId: String? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.sessionId = sessionId
        self.content = content
        self.attachments = attachments
        self.position = position
        self.status = status
        self.agentId = agentId
        self.modelId = modelId
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }
}

public struct HubEnqueuePendingRequest: Codable, Equatable, Sendable {
    public var content: String
    public var attachments: [HubImageAttachment]
    public var agentId: String
    public var modelId: String

    public init(
        content: String,
        attachments: [HubImageAttachment] = [],
        agentId: String = "",
        modelId: String = ""
    ) {
        self.content = content
        self.attachments = attachments
        self.agentId = agentId
        self.modelId = modelId
    }
}

public struct HubPendingSteerResponse: Codable, Equatable, Sendable {
    public var status: String
    public var pending: HubPendingMessage

    public init(status: String, pending: HubPendingMessage) {
        self.status = status
        self.pending = pending
    }
}

public struct HubUsageSummary: Codable, Equatable, Sendable {
    public var promptTokens: Int64
    public var completionTokens: Int64
    public var totalTokens: Int64
    public var cacheReadTokens: Int64?
    public var cacheCreationTokens: Int64?
    public var callCount: Int64
    public var maxPromptTokens: Int64?
    public var turnCount: Int64
    public var avgTurnTokens: Int64?

    public init(
        promptTokens: Int64 = 0,
        completionTokens: Int64 = 0,
        totalTokens: Int64 = 0,
        cacheReadTokens: Int64? = nil,
        cacheCreationTokens: Int64? = nil,
        callCount: Int64 = 0,
        maxPromptTokens: Int64? = nil,
        turnCount: Int64 = 0,
        avgTurnTokens: Int64? = nil
    ) {
        self.promptTokens = promptTokens
        self.completionTokens = completionTokens
        self.totalTokens = totalTokens
        self.cacheReadTokens = cacheReadTokens
        self.cacheCreationTokens = cacheCreationTokens
        self.callCount = callCount
        self.maxPromptTokens = maxPromptTokens
        self.turnCount = turnCount
        self.avgTurnTokens = avgTurnTokens
    }
}

public struct HubUsageRow: Codable, Equatable, Sendable {
    public var grain: String
    public var refId: String
    public var projectId: String?
    public var sessionId: String?
    public var model: String?
    public var agentId: String?
    public var promptTokens: Int64
    public var completionTokens: Int64
    public var totalTokens: Int64
    public var cacheReadTokens: Int64?
    public var cacheCreationTokens: Int64?
    public var callCount: Int64
    public var maxPromptTokens: Int64?
    public var updatedAt: String

    public init(
        grain: String,
        refId: String,
        projectId: String? = nil,
        sessionId: String? = nil,
        model: String? = nil,
        agentId: String? = nil,
        promptTokens: Int64 = 0,
        completionTokens: Int64 = 0,
        totalTokens: Int64 = 0,
        cacheReadTokens: Int64? = nil,
        cacheCreationTokens: Int64? = nil,
        callCount: Int64 = 0,
        maxPromptTokens: Int64? = nil,
        updatedAt: String = ""
    ) {
        self.grain = grain
        self.refId = refId
        self.projectId = projectId
        self.sessionId = sessionId
        self.model = model
        self.agentId = agentId
        self.promptTokens = promptTokens
        self.completionTokens = completionTokens
        self.totalTokens = totalTokens
        self.cacheReadTokens = cacheReadTokens
        self.cacheCreationTokens = cacheCreationTokens
        self.callCount = callCount
        self.maxPromptTokens = maxPromptTokens
        self.updatedAt = updatedAt
    }
}

public struct HubUsageBreakdown: Codable, Equatable, Sendable {
    public var summary: HubUsageSummary
    public var turns: [HubUsageRow]?
    public var sessions: [HubUsageRow]?
    public var models: [HubUsageRow]?
    public var agents: [HubUsageRow]?

    public init(
        summary: HubUsageSummary,
        turns: [HubUsageRow]? = nil,
        sessions: [HubUsageRow]? = nil,
        models: [HubUsageRow]? = nil,
        agents: [HubUsageRow]? = nil
    ) {
        self.summary = summary
        self.turns = turns
        self.sessions = sessions
        self.models = models
        self.agents = agents
    }
}

public struct HubFileNode: Codable, Equatable, Sendable {
    public var name: String
    public var path: String
    public var isDir: Bool
    public var size: UInt64?
    public var children: [HubFileNode]?

    public init(
        name: String,
        path: String,
        isDir: Bool,
        size: UInt64? = nil,
        children: [HubFileNode]? = nil
    ) {
        self.name = name
        self.path = path
        self.isDir = isDir
        self.size = size
        self.children = children
    }
}

public struct HubFileContent: Codable, Equatable, Sendable {
    public var name: String
    public var path: String
    public var size: UInt64
    public var contentType: String
    public var content: String
    public var binary: Bool

    public init(
        name: String,
        path: String,
        size: UInt64,
        contentType: String,
        content: String,
        binary: Bool
    ) {
        self.name = name
        self.path = path
        self.size = size
        self.contentType = contentType
        self.content = content
        self.binary = binary
    }
}

public struct HubFileChange: Codable, Equatable, Sendable {
    public var seq: Int64
    public var turnId: String
    public var callId: String
    public var tool: String
    public var path: String
    public var op: String
    public var at: String?
    public var diff: String?
    public var bytes: Int64?

    public init(
        seq: Int64,
        turnId: String,
        callId: String,
        tool: String,
        path: String,
        op: String,
        at: String? = nil,
        diff: String? = nil,
        bytes: Int64? = nil
    ) {
        self.seq = seq
        self.turnId = turnId
        self.callId = callId
        self.tool = tool
        self.path = path
        self.op = op
        self.at = at
        self.diff = diff
        self.bytes = bytes
    }
}

public struct HubFileChangesResponse: Codable, Equatable, Sendable {
    public var changes: [HubFileChange]?

    public init(changes: [HubFileChange]? = nil) {
        self.changes = changes
    }
}

public extension HubFileChange {
    /// Project-relative form of the recorded path, matching the desktop
    /// shell: strip the project directory prefix, otherwise trim ./ and
    /// leading slashes so the files API can resolve it.
    func projectRelativePath(directory: String?) -> String {
        let path = path.replacingOccurrences(of: "\\", with: "/")
        let directory = (directory ?? "").replacingOccurrences(of: "\\", with: "/")
        let trimmedDirectory = directory.hasSuffix("/") ? String(directory.dropLast()) : directory
        if !trimmedDirectory.isEmpty, path.hasPrefix(trimmedDirectory) {
            let rest = path.dropFirst(trimmedDirectory.count)
            return String(rest.drop(while: { $0 == "/" }))
        }
        var rest = Substring(path)
        while rest.hasPrefix("./") { rest = rest.dropFirst(2) }
        return String(rest)
    }
}

public struct HubMemory: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var scope: String
    public var scopeId: String
    public var key: String
    public var content: String
    public var updatedAt: String

    public init(
        id: String,
        scope: String,
        scopeId: String,
        key: String,
        content: String,
        updatedAt: String = ""
    ) {
        self.id = id
        self.scope = scope
        self.scopeId = scopeId
        self.key = key
        self.content = content
        self.updatedAt = updatedAt
    }
}

public struct HubSkill: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var description: String
    public var license: String?
    public var compatibility: String?
    public var metadata: [String: String]?
    public var allowedTools: String?
    public var keywords: [String]?
    public var toolIds: [String]?
    public var systemHint: String
    public var body: String
    public var sourcePath: String?
    public var dir: String?
    public var projectId: String?
    public var source: String?
    public var builtin: Bool
    public var marketSource: String?

    public init(
        id: String,
        name: String,
        description: String = "",
        license: String? = nil,
        compatibility: String? = nil,
        metadata: [String: String]? = nil,
        allowedTools: String? = nil,
        keywords: [String]? = nil,
        toolIds: [String]? = nil,
        systemHint: String = "",
        body: String = "",
        sourcePath: String? = nil,
        dir: String? = nil,
        projectId: String? = nil,
        source: String? = nil,
        builtin: Bool = false,
        marketSource: String? = nil
    ) {
        self.id = id
        self.name = name
        self.description = description
        self.license = license
        self.compatibility = compatibility
        self.metadata = metadata
        self.allowedTools = allowedTools
        self.keywords = keywords
        self.toolIds = toolIds
        self.systemHint = systemHint
        self.body = body
        self.sourcePath = sourcePath
        self.dir = dir
        self.projectId = projectId
        self.source = source
        self.builtin = builtin
        self.marketSource = marketSource
    }
}

public struct HubStatusResponse: Codable, Equatable, Sendable {
    public var status: String?

    public init(status: String? = nil) {
        self.status = status
    }
}
