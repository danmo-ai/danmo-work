import Foundation

public struct ToolCard: Equatable, Identifiable, Sendable {
    public var id: String { callId }
    public var callId: String
    public var name: String
    public var description: String
    public var status: String
    public var input: String
    public var output: String
    public var error: String
    public var cursor: Int
}

public enum TimelineRow: Equatable, Identifiable, Sendable {
    case message(id: String, role: MessageRole, text: String)
    case thinking(id: String, text: String, running: Bool)
    case tools(id: String, cards: [ToolCard])
    case approval(id: String, approvalId: String, payload: JSONValue, decided: Bool)
    case ask(id: String, askId: String, question: String)
    case files(id: String, turnId: String, files: [HubFileChange])

    public var id: String {
        switch self {
        case .message(let id, _, _), .thinking(let id, _, _), .tools(let id, _), .approval(let id, _, _, _), .ask(let id, _, _), .files(let id, _, _):
            return id
        }
    }
}

public enum MessageRole: String, Equatable, Sendable {
    case user
    case agent
    case system
}

public struct TimelineSnapshot: Equatable, Sendable {
    public var rows: [TimelineRow]
    public var pendingApprovals: [TimelineRow]
    public var pendingAsks: [TimelineRow]
    public var working: Bool
    public var activeTurnId: String?
    public var paused = false
    public var pausing = false
    public var retryTurnId: String?
    public var askOptions: [String: [String]]

    public init(
        rows: [TimelineRow] = [],
        pendingApprovals: [TimelineRow] = [],
        pendingAsks: [TimelineRow] = [],
        working: Bool = false,
        activeTurnId: String? = nil,
        askOptions: [String: [String]] = [:]
    ) {
        self.rows = rows
        self.pendingApprovals = pendingApprovals
        self.pendingAsks = pendingAsks
        self.working = working
        self.activeTurnId = activeTurnId
        self.askOptions = askOptions
    }
}

public enum TimelineProjection {
    /// Flatten v2 timeline items into the same presentation events the desktop shell uses,
    /// then shape them into phone rows.
    public static func snapshot(
        items: [TimelineItem],
        decided: Set<String> = [],
        resolvedAsks: Set<String> = [],
        fileChanges: [String: [HubFileChange]] = [:]
    ) -> TimelineSnapshot {
        let events = items.flatMap(presentationEvents)
        return snapshot(events: events, decided: decided, resolvedAsks: resolvedAsks, fileChanges: fileChanges)
    }

    /// Group a session's file-change journal per turn, aggregated per path in
    /// first-touch order: the latest record wins, and a file created then
    /// deleted inside the turn drops out. Mirrors the desktop checkpoint
    /// journal and the IM channel turn-end report.
    public static func aggregateFileChanges(_ changes: [HubFileChange]) -> [String: [HubFileChange]] {
        var order: [String: [String]] = [:]
        var latest: [String: [String: HubFileChange]] = [:]
        var created: [String: Set<String>] = [:]
        for change in changes.sorted(by: { $0.seq < $1.seq }) {
            guard !change.path.isEmpty, !change.turnId.isEmpty else { continue }
            if latest[change.turnId]?[change.path] == nil {
                order[change.turnId, default: []].append(change.path)
            }
            if change.op == "create" {
                created[change.turnId, default: []].insert(change.path)
            }
            latest[change.turnId, default: [:]][change.path] = change
        }
        var result: [String: [HubFileChange]] = [:]
        for (turnId, paths) in order {
            let files = paths.compactMap { path -> HubFileChange? in
                guard let change = latest[turnId]?[path] else { return nil }
                if change.op == "delete", created[turnId]?.contains(path) == true { return nil }
                return change
            }
            if !files.isEmpty { result[turnId] = files }
        }
        return result
    }

    public static func presentationEvents(_ item: TimelineItem) -> [PresentationEvent] {
        let cursor = Int(item.cursor) ?? 0
        switch item.type {
        case "assistant":
            var events: [PresentationEvent] = []
            for block in item.blocks ?? [] {
                let kind: String
                let offset: Int
                switch block.type {
                case "thinking":
                    kind = "agent.thinking"
                    offset = 0
                case "text":
                    kind = "agent.message"
                    offset = 1
                default:
                    continue
                }
                events.append(PresentationEvent(
                    seq: cursor * 4 + offset,
                    type: kind,
                    turnId: item.turnId,
                    payload: .object(["text": .string(block.text ?? "")])
                ))
            }
            return events
        case "user":
            return [PresentationEvent(seq: cursor * 4, type: "user.message", turnId: item.turnId, payload: item.payload ?? .object([:]))]
        default:
            return [PresentationEvent(seq: cursor * 4, type: item.type, turnId: item.turnId, payload: item.payload ?? .object([:]))]
        }
    }

    static func snapshot(
        events: [PresentationEvent],
        decided: Set<String>,
        resolvedAsks: Set<String>,
        fileChanges: [String: [HubFileChange]] = [:]
    ) -> TimelineSnapshot {
        var toolCards: [String: ToolCard] = [:]
        var kept: [PresentationEvent] = []
        var decidedIds = decided
        var resolved = resolvedAsks
        var working = false
        var activeTurnId: String?
        var retryTurnId: String?
        var paused = false
        var pausing = false
        let childIDs = Set(events.compactMap { event in
            event.type == "delegate.started" ? event.payload["childTurnId"]?.string : nil
        })
        var askByCall: [String: String] = [:]
        var askOptions: [String: [String]] = [:]

        for event in events.sorted(by: { $0.seq < $1.seq }) {
            let payload = event.payload.object ?? [:]
            if event.type.hasPrefix("turn."), let id = event.turnId, childIDs.contains(id) {
                continue
            }
            switch event.type {
            case "turn.pausing", "turn.paused", "turn.running", "turn.waiting", "turn.started":
                paused = event.type == "turn.paused"
                pausing = event.type == "turn.pausing"
                retryTurnId = nil
                working = true
                activeTurnId = event.turnId ?? activeTurnId
            case "turn.ended", "turn.failed":
                // Keep the end marker when this turn has changed files, so the
                // transcript can show the turn-end file list after the answer.
                if let id = event.turnId, let files = fileChanges[id], !files.isEmpty {
                    kept.append(event)
                }
                if let activeTurnId, let id = event.turnId, id != activeTurnId { continue }
                paused = false
                pausing = false
                retryTurnId = event.type == "turn.failed" ? event.turnId : nil
                let cancelled = payload["status"]?.string == "cancelled"
                for key in toolCards.keys {
                    if toolCards[key]?.status == "running" || toolCards[key]?.status == "pending" {
                        toolCards[key]?.status = cancelled ? "cancelled" : "error"
                        if toolCards[key]?.error.isEmpty == true {
                            toolCards[key]?.error = cancelled ? "cancelled" : "interrupted"
                        }
                    }
                }
                working = false
                activeTurnId = nil
            case "permission.ask":
                let approvalId = payload["approvalId"]?.string ?? payload["id"]?.string ?? ""
                let callId = payload["callId"]?.string ?? ""
                if !approvalId.isEmpty, !callId.isEmpty {
                    askByCall[callId] = approvalId
                }
                kept.append(event)
            case "permission.decided":
                if let id = payload["approvalId"]?.string ?? payload["id"]?.string {
                    decidedIds.insert(id)
                }
            case "ask_user.resolved", "ask_user.answered", "ask_user.expired":
                if let id = payload["askId"]?.string ?? payload["id"]?.string ?? payload["callId"]?.string {
                    resolved.insert(id)
                }
            default:
                if event.type.hasPrefix("tool.") {
                    mergeTool(&toolCards, event)
                    if event.type == "tool.completed", payload["name"]?.string == "ask_user", let callId = payload["callId"]?.string {
                        resolved.insert(callId)
                    }
                    if let callId = payload["callId"]?.string, let approvalId = askByCall[callId],
                       event.type == "tool.running" || event.type == "tool.completed" || event.type == "tool.error" {
                        decidedIds.insert(approvalId)
                    }
                } else if !noise.contains(event.type) {
                    kept.append(event)
                }
            }
        }

        if toolCards.values.contains(where: { $0.status == "running" || $0.status == "pending" }) {
            working = true
        }

        for card in toolCards.values {
            let synth = PresentationEvent(seq: card.cursor, type: "__tool_card__", turnId: nil, payload: .object([
                "callId": .string(card.callId),
            ]), card: card)
            if let index = kept.firstIndex(where: { $0.seq > card.cursor }) {
                kept.insert(synth, at: index)
            } else {
                kept.append(synth)
            }
        }
        kept.sort { $0.seq < $1.seq }

        var rows: [TimelineRow] = []
        var index = 0
        while index < kept.count {
            let event = kept[index]
            if event.type == "__tool_card__" {
                var cards: [ToolCard] = []
                let start = event.seq
                while index < kept.count, kept[index].type == "__tool_card__", let card = kept[index].card {
                    cards.append(card)
                    index += 1
                }
                rows.append(.tools(id: "tg-\(start)", cards: cards))
                continue
            }
            let payload = event.payload
            switch event.type {
            case "user.message":
                let text = payload.text(keys: ["content", "text", "message"])
                rows.append(.message(id: "u-\(event.seq)", role: .user, text: text.isEmpty ? "(消息)" : text))
            case "agent.message":
                let text = payload.text()
                if !text.isEmpty {
                    rows.append(.message(id: "a-\(event.seq)", role: .agent, text: text))
                }
            case "agent.thinking":
                let text = payload.text()
                if !text.isEmpty {
                    rows.append(.thinking(id: "t-\(event.seq)", text: text, running: working))
                }
            case "permission.ask":
                let id = payload["approvalId"]?.string ?? payload["id"]?.string ?? ""
                if !id.isEmpty {
                    rows.append(.approval(id: "ap-\(event.seq)", approvalId: id, payload: payload, decided: decidedIds.contains(id)))
                }
            case "ask_user.pending":
                let id = payload["askId"]?.string ?? payload["id"]?.string ?? payload["callId"]?.string ?? ""
                if !id.isEmpty, !resolved.contains(id) {
                    let question = payload.text(keys: ["question", "prompt", "text", "content"])
                    let options = payload["options"]?.array?.compactMap { option -> String? in
                        if let text = option.string { return text }
                        return option.text(keys: ["label", "title", "text", "value"])
                    } ?? []
                    if !options.isEmpty { askOptions[id] = options }
                    rows.append(.ask(id: "ask-\(event.seq)", askId: id, question: question.isEmpty ? "请输入回答" : question))
                }
            case "turn.ended", "turn.failed":
                if let id = event.turnId, let files = fileChanges[id], !files.isEmpty {
                    rows.append(.files(id: "files-\(id)", turnId: id, files: files))
                }
            case "error":
                rows.append(.message(id: "err-\(event.seq)", role: .system, text: payload.text().isEmpty ? event.type : payload.text()))
            default:
                break
            }
            index += 1
        }

        let approvals = rows.filter {
            if case .approval(_, _, _, let decided) = $0 { return !decided }
            return false
        }
        let asks = rows.filter {
            if case .ask = $0 { return true }
            return false
        }
        var snapshot = TimelineSnapshot(
            rows: rows,
            pendingApprovals: approvals,
            pendingAsks: asks,
            working: working,
            activeTurnId: activeTurnId,
            askOptions: askOptions
        )
        snapshot.paused = paused
        snapshot.pausing = pausing
        snapshot.retryTurnId = retryTurnId
        return snapshot
    }

    private static let noise: Set<String> = [
        "turn.started", "turn.ended", "turn.failed", "step.started", "step.ended", "llm.usage", "report",
    ]

    private static func mergeTool(_ cards: inout [String: ToolCard], _ event: PresentationEvent) {
        let payload = event.payload.object ?? [:]
        let callId = payload["callId"]?.string ?? ""
        guard !callId.isEmpty else { return }
        let input = inputText(payload["input"] ?? payload["arguments"] ?? payload["args"])
        if var existing = cards[callId] {
            if !input.isEmpty { existing.input = input }
            if let description = payload["description"]?.string { existing.description = description }
            applyStatus(&existing, event)
            cards[callId] = existing
            return
        }
        var card = ToolCard(
            callId: callId,
            name: payload["name"]?.string ?? "",
            description: payload["description"]?.string ?? "",
            status: "pending",
            input: input,
            output: payload["output"]?.string ?? "",
            error: payload["error"]?.string ?? "",
            cursor: event.seq
        )
        applyStatus(&card, event)
        cards[callId] = card
    }

    private static func applyStatus(_ card: inout ToolCard, _ event: PresentationEvent) {
        let payload = event.payload.object ?? [:]
        switch event.type {
        case "tool.pending":
            card.status = "pending"
        case "tool.running":
            card.status = "running"
        case "tool.completed":
            card.status = "completed"
            if let output = payload["output"]?.string { card.output = output }
        case "tool.error":
            let error = payload["error"]?.string ?? ""
            card.status = (error == "cancelled" || error.localizedCaseInsensitiveContains("context canceled")) ? "cancelled" : "error"
            card.error = error
        default:
            break
        }
    }

    private static func inputText(_ value: JSONValue?) -> String {
        guard let value, value != .null else { return "" }
        if let text = value.string { return text }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        guard let data = try? encoder.encode(value) else { return "" }
        return String(data: data, encoding: .utf8) ?? ""
    }
}

public struct PresentationEvent: Equatable, Sendable {
    public var seq: Int
    public var type: String
    public var turnId: String?
    public var payload: JSONValue
    public var card: ToolCard?

    public init(seq: Int, type: String, turnId: String?, payload: JSONValue, card: ToolCard? = nil) {
        self.seq = seq
        self.type = type
        self.turnId = turnId
        self.payload = payload
        self.card = card
    }
}

public enum ApprovalCopy {
    public static func reason(_ payload: JSONValue) -> String {
        let reason = payload["reason"]?.string ?? ""
        let domain = payload["domain"]?.string ?? ""
        switch reason {
        case "network":
            return "需要完全出站"
        case "network_domain":
            return domain.isEmpty ? "允许新域名" : "允许域名 \(domain)"
        case "dangerous_command":
            return "危险命令"
        case "unsandboxed":
            return "未隔离环境"
        case "desktop_control":
            return "桌面控制"
        default:
            return payload.text(keys: ["description", "tool", "name"]).isEmpty ? "需要确认" : payload.text(keys: ["description", "tool", "name"])
        }
    }

    public static func allowsSession(_ payload: JSONValue) -> Bool {
        if let options = payload["scopeOptions"]?.array {
            return options.contains(.string("session"))
        }
        let reason = payload["reason"]?.string ?? ""
        return reason == "network" || reason == "network_domain"
    }
}
