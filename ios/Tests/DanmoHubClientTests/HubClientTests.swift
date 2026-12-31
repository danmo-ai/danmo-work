import Foundation
import XCTest
@testable import DanmoHubClient

final class HubClientTests: XCTestCase {
    func testRootControlsSurviveChildCompletionAndSignalReplay() {
        var items = [
            TimelineItem(id: "a", cursor: "1", turnId: "root", type: "turn.started"),
            TimelineItem(id: "b", cursor: "2", turnId: "root", type: "delegate.started",
                         payload: .object(["childTurnId": .string("child")])),
            TimelineItem(id: "c", cursor: "3", turnId: "child", type: "turn.started"),
            TimelineItem(id: "d", cursor: "4", turnId: "root", type: "turn.paused"),
            TimelineItem(id: "e", cursor: "5", turnId: "child", type: "turn.ended")
        ]
        let paused = TimelineProjection.snapshot(items: items, decided: [], resolvedAsks: [])
        XCTAssertEqual(paused.activeTurnId, "root")
        XCTAssertTrue(paused.working && paused.paused)
        items.append(TimelineItem(id: "f", cursor: "6", turnId: "root", type: "turn.running"))
        XCTAssertFalse(TimelineProjection.snapshot(items: items, decided: [], resolvedAsks: []).paused)
        items.append(TimelineItem(id: "g", cursor: "7", turnId: "root", type: "turn.failed"))
        let failed = TimelineProjection.snapshot(items: items, decided: [], resolvedAsks: [])
        XCTAssertEqual(failed.retryTurnId, "root")
        XCTAssertFalse(failed.working)
    }

    func testNormalizeHubURL() throws {
        XCTAssertEqual(try HubURL.normalize("hub.danmo.work").absoluteString, "https://hub.danmo.work")
        XCTAssertEqual(try HubURL.normalize("https://hub.example.com/").host, "hub.example.com")
        XCTAssertEqual(try HubURL.normalize("http://127.0.0.1:8443").absoluteString, "http://127.0.0.1:8443")
    }

    func testSSEParserReadsTimelineEvents() {
        var parser = SSEParser()
        let events = parser.push("event: timeline\nid: 4\ndata: {\"id\":\"j_4\"}\n\n: keep-alive\n\n")
        XCTAssertEqual(events.count, 1)
        XCTAssertEqual(events[0].event, "timeline")
        XCTAssertEqual(events[0].id, "4")
        XCTAssertEqual(events[0].data, "{\"id\":\"j_4\"}")
    }

    func testTimelineProjectionBuildsPhoneRows() {
        let items = [
            TimelineItem(id: "j_1", cursor: "1", type: "user", payload: .object(["content": .string("改这个文件")])),
            TimelineItem(
                id: "j_2",
                cursor: "2",
                turnId: "turn-1",
                type: "assistant",
                blocks: [
                    TimelineBlock(key: "thinking", type: "thinking", text: "先看目录"),
                    TimelineBlock(key: "text", type: "text", text: "我来改。"),
                ]
            ),
            TimelineItem(
                id: "j_3",
                cursor: "3",
                turnId: "turn-1",
                type: "tool.running",
                payload: .object(["callId": .string("c1"), "name": .string("edit"), "description": .string("改文件")])
            ),
            TimelineItem(
                id: "j_4",
                cursor: "4",
                type: "permission.ask",
                payload: .object([
                    "approvalId": .string("ap1"),
                    "callId": .string("c1"),
                    "reason": .string("dangerous_command"),
                    "description": .string("rm -rf build"),
                ])
            ),
            TimelineItem(
                id: "j_5",
                cursor: "5",
                type: "ask_user.pending",
                payload: .object(["askId": .string("ask1"), "question": .string("用哪个分支？")])
            ),
        ]
        let snap = TimelineProjection.snapshot(items: items)
        XCTAssertEqual(snap.rows.count, 6)
        XCTAssertTrue(snap.working)
        XCTAssertEqual(snap.pendingApprovals.count, 1)
        XCTAssertEqual(snap.pendingAsks.count, 1)
        if case .message(_, .user, let text) = snap.rows[0] {
            XCTAssertEqual(text, "改这个文件")
        } else {
            XCTFail("expected user message")
        }
    }

    func testWorkspaceLayoutUsesOfferedWidthInsteadOfDeviceTraits() {
        XCTAssertEqual(WorkspaceColumnLayout(offeredWidth: 466), .compact)
        XCTAssertEqual(WorkspaceColumnLayout(offeredWidth: 669), .compact)
        XCTAssertEqual(WorkspaceColumnLayout(offeredWidth: 867), .sessionDetail)
        XCTAssertEqual(WorkspaceColumnLayout(offeredWidth: 1_100), .sessionDetail)
        XCTAssertEqual(WorkspaceColumnLayout(offeredWidth: 1_200), .threeColumn)
    }

    func testFoldSplitKeepsPanesOffAVerticalHinge() {
        let split = FoldSplitLayout.split(
            size: CGSize(width: 800, height: 600),
            division: CGRect(x: 380, y: 0, width: 40, height: 600)
        )
        XCTAssertEqual(split.axis, .vertical)
        XCTAssertEqual(split.primary.width, 380)
        XCTAssertEqual(split.gap.width, 40)
        XCTAssertEqual(split.secondary.minX, 420)
        XCTAssertEqual(split.secondary.width, 380)
    }

    func testFoldSplitStacksPanesAroundAHorizontalHinge() {
        let split = FoldSplitLayout.split(
            size: CGSize(width: 400, height: 800),
            division: CGRect(x: 0, y: 380, width: 400, height: 40)
        )
        XCTAssertEqual(split.axis, .horizontal)
        XCTAssertEqual(split.primary.height, 380)
        XCTAssertEqual(split.secondary.minY, 420)
        XCTAssertEqual(split.secondary.height, 380)
    }

    func testStructuredAskOptionsSurviveTimelineProjection() {
        let item = TimelineItem(
            id: "ask-options", cursor: "1", type: "ask_user.pending",
            payload: .object([
                "askId": .string("ask1"),
                "question": .string("选哪个方案？"),
                "options": .array([.string("A"), .object(["label": .string("B")])]),
            ])
        )
        let snapshot = TimelineProjection.snapshot(items: [item])
        XCTAssertEqual(snapshot.askOptions["ask1"], ["A", "B"])
        XCTAssertEqual(snapshot.pendingAsks.count, 1)
    }

    func testDecidedApprovalDropsFromPending() {
        let items = [
            TimelineItem(
                id: "j_1",
                cursor: "1",
                type: "permission.ask",
                payload: .object(["approvalId": .string("ap1"), "callId": .string("c1")])
            ),
            TimelineItem(
                id: "j_2",
                cursor: "2",
                type: "permission.decided",
                payload: .object(["approvalId": .string("ap1")])
            ),
        ]
        let snap = TimelineProjection.snapshot(items: items)
        XCTAssertTrue(snap.pendingApprovals.isEmpty)
    }

    func testAggregateFileChangesDedupesPerPathAndCancelsCreateDelete() {
        let changes = [
            HubFileChange(seq: 1, turnId: "t1", callId: "c1", tool: "write", path: "b.swift", op: "create"),
            HubFileChange(seq: 2, turnId: "t1", callId: "c2", tool: "edit", path: "a.swift", op: "update"),
            HubFileChange(seq: 3, turnId: "t1", callId: "c3", tool: "edit", path: "b.swift", op: "update", bytes: 12),
            HubFileChange(seq: 4, turnId: "t1", callId: "c4", tool: "write", path: "tmp.swift", op: "create"),
            HubFileChange(seq: 5, turnId: "t1", callId: "c5", tool: "delete_file", path: "tmp.swift", op: "delete"),
            HubFileChange(seq: 6, turnId: "t2", callId: "c6", tool: "edit", path: "old.swift", op: "delete"),
        ]
        let grouped = TimelineProjection.aggregateFileChanges(changes)
        XCTAssertEqual(grouped["t1"]?.map(\.path), ["b.swift", "a.swift"])
        XCTAssertEqual(grouped["t1"]?.first?.op, "update")
        XCTAssertEqual(grouped["t1"]?.first?.bytes, 12)
        XCTAssertEqual(grouped["t2"]?.map(\.path), ["old.swift"])
        XCTAssertNil(grouped["t3"])
    }

    func testTurnEndEmitsChangedFilesRowAfterTheAnswer() {
        let items = [
            TimelineItem(id: "j_1", cursor: "1", type: "user", payload: .object(["content": .string("改文件")])),
            TimelineItem(
                id: "j_2", cursor: "2", turnId: "t1", type: "assistant",
                blocks: [TimelineBlock(key: "text", type: "text", text: "改好了。")]
            ),
            TimelineItem(id: "j_3", cursor: "3", turnId: "t1", type: "turn.ended"),
            TimelineItem(
                id: "j_4", cursor: "4", turnId: "t1", type: "delegate.started",
                payload: .object(["childTurnId": .string("child")])
            ),
            TimelineItem(id: "j_5", cursor: "5", turnId: "child", type: "turn.ended"),
        ]
        let fileChanges = [
            "t1": [HubFileChange(seq: 1, turnId: "t1", callId: "c1", tool: "edit", path: "a.swift", op: "update")],
            "child": [HubFileChange(seq: 2, turnId: "child", callId: "c2", tool: "write", path: "b.swift", op: "create")],
        ]
        let snap = TimelineProjection.snapshot(items: items, fileChanges: fileChanges)
        XCTAssertFalse(snap.working)
        XCTAssertEqual(snap.rows.count, 3)
        guard case .files(let id, let turnId, let files) = snap.rows[2] else {
            return XCTFail("expected a turn-end files row, got \(snap.rows)")
        }
        XCTAssertEqual(id, "files-t1")
        XCTAssertEqual(turnId, "t1")
        XCTAssertEqual(files.map(\.path), ["a.swift"])
        // Without the journal the end marker stays invisible, as before.
        let plain = TimelineProjection.snapshot(items: items)
        XCTAssertEqual(plain.rows.count, 2)
    }

    func testFileChangeProjectRelativePathMatchesDesktop() {
        let change = HubFileChange(
            seq: 1, turnId: "t1", callId: "c1", tool: "edit",
            path: "/Users/me/proj/src/a.swift", op: "update"
        )
        XCTAssertEqual(change.projectRelativePath(directory: "/Users/me/proj"), "src/a.swift")
        XCTAssertEqual(change.projectRelativePath(directory: "/Users/me/proj/"), "src/a.swift")
        XCTAssertEqual(change.projectRelativePath(directory: nil), "/Users/me/proj/src/a.swift")
        let relative = HubFileChange(
            seq: 2, turnId: "t1", callId: "c2", tool: "edit", path: "./docs/b.md", op: "update"
        )
        XCTAssertEqual(relative.projectRelativePath(directory: "/Users/me/proj"), "docs/b.md")
    }
}


#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

final class HubMobileAPIContractTests: XCTestCase {
    override func tearDown() {
        HubMobileURLProtocol.handler = nil
        super.tearDown()
    }

    func testMobileResponseDTOsMatchServerFieldNames() throws {
        let agent = try JSONDecoder().decode(HubAgent.self, from: Data(#"""
        {
          "id":"expert","name":"Expert","description":"Desc","persona":"Persona",
          "mode":"primary","systemPrompt":"Prompt","steps":3,
          "skillIds":["skill"],"tools":[{"toolId":"read","riskLevel":"safe"}],
          "knowledgeIds":[],"canDelegate":true,"builtin":true
        }
        """#.utf8))
        XCTAssertEqual(agent.tools?.first?.toolId, "read")
        XCTAssertEqual(agent.systemPrompt, "Prompt")
        XCTAssertTrue(agent.canDelegate)

        let model = try JSONDecoder().decode(HubEnabledModel.self, from: Data(#"""
        {
          "id":"provider/model","name":"Model","providerId":"provider",
          "catalogProviderId":"catalog","enabled":true,"availableEfforts":["high"],
          "vision":true,"protocolDialect":"openai","contextWindow":128000,
          "maxInputTokens":100000,"maxOutputTokens":8192,
          "generation":{"maxOutputTokens":4096,"reasoning":{"effort":"high","budgetTokens":2048}}
        }
        """#.utf8))
        XCTAssertEqual(model.catalogProviderId, "catalog")
        XCTAssertEqual(model.generation.reasoning?.budgetTokens, 2_048)

        let usage = try JSONDecoder().decode(HubUsageBreakdown.self, from: Data(#"""
        {"summary":{"promptTokens":1,"completionTokens":2,"totalTokens":3,"callCount":1,"turnCount":1}}
        """#.utf8))
        XCTAssertEqual(usage.summary.totalTokens, 3)
        XCTAssertNil(usage.turns)

        let skill = try JSONDecoder().decode(HubSkill.self, from: Data(#"""
        {"id":"skill","name":"Skill","description":"Desc","keywords":null,"toolIds":null,"systemHint":"","body":"","builtin":false}
        """#.utf8))
        XCTAssertNil(skill.keywords)
        XCTAssertNil(skill.toolIds)
    }

    func testTurnControlEndpoints() async throws {
        var paths: [String] = []
        let client = makeClient { request in
            XCTAssertEqual(request.httpMethod, "POST")
            paths.append(request.url!.path)
            return Self.jsonResponse(#"{"requested":true}"#)
        }
        for action in [HubClient.TurnAction.pause, .resume, .retry] {
            try await client.controlTurn(sessionId: "s", turnId: "t", action: action)
        }
        XCTAssertEqual(paths.map { String($0.split(separator: "/").last!) }, ["pause", "resume", "retry"])
    }

    func testCreateSessionAndSendMessageEncodeExtendedPayloads() async throws {
        var requests: [URLRequest] = []
        var bodies: [[String: Any]] = []
        let client = makeClient { request in
            requests.append(request)
            if let data = Self.requestBody(request),
               let body = try JSONSerialization.jsonObject(with: data) as? [String: Any] {
                bodies.append(body)
            }
            if request.url?.path.hasSuffix("/turns") == true {
                return Self.jsonResponse(#"{"turnId":"turn-1"}"#)
            }
            return Self.jsonResponse(#"{"id":"session-1","content":"Hello","status":"active","createdAt":"now","updatedAt":"now"}"#)
        }
        let attachment = HubImageAttachment(name: "screen.png", mimeType: "image/png", data: "aGVsbG8=")

        _ = try await client.createSession(
            content: "Hello",
            projectId: "project-1",
            agentId: "expert",
            modelId: "provider/model",
            title: "Title",
            planMode: true,
            attachments: [attachment]
        )
        let turnId = try await client.sendMessage(
            sessionId: "session-1",
            text: "Continue",
            agentId: "expert",
            modelId: "provider/model",
            attachments: [attachment]
        )

        XCTAssertEqual(turnId, "turn-1")
        XCTAssertEqual(requests.map(\.httpMethod), ["POST", "POST"])
        XCTAssertEqual(bodies[0]["agentId"] as? String, "expert")
        XCTAssertEqual(bodies[0]["planMode"] as? Bool, true)
        XCTAssertEqual(bodies[1]["userInput"] as? String, "Continue")
        let encodedAttachment = bodies[0]["attachments"] as? [[String: Any]]
        XCTAssertEqual(encodedAttachment?.first?["type"] as? String, "image")
        XCTAssertEqual(encodedAttachment?.first?["mimeType"] as? String, "image/png")
        XCTAssertEqual(encodedAttachment?.first?["data"] as? String, "aGVsbG8=")
    }

    func testFileChangesAcceptNullAndEscapePathAndQueryValues() async throws {
        var requestedURL: URL?
        let client = makeClient { request in
            requestedURL = request.url
            return Self.jsonResponse(#"{"changes":null}"#)
        }

        let changes = try await client.sessionFileChanges(
            sessionId: "session/a ?#%",
            turnId: "turn/a & b",
            afterSeq: 7
        )

        XCTAssertTrue(changes.isEmpty)
        let url = try XCTUnwrap(requestedURL?.absoluteString)
        XCTAssertTrue(url.contains("/sessions/session%2Fa%20%3F%23%25/file-changes?"))
        XCTAssertTrue(url.contains("afterSeq=7"))
        XCTAssertTrue(url.contains("turnId=turn%2Fa%20%26%20b"))
    }

    func testProjectFilesMemoriesAndSkillsEscapeQueries() async throws {
        var requestedURLs: [URL] = []
        let client = makeClient { request in
            requestedURLs.append(try XCTUnwrap(request.url))
            if request.url?.path.hasSuffix("/files/content") == true {
                return Self.jsonResponse(#"{"name":"a.txt","path":"docs/a.txt","size":1,"contentType":"text/plain","content":"a","binary":false}"#)
            }
            return Self.jsonResponse("[]")
        }

        _ = try await client.projectFileContent(projectId: "p/1", path: "docs/a b&c.txt")
        _ = try await client.memories(projectId: "p/1", agentId: "a&1", allAgents: true)
        _ = try await client.skills(projectId: "p/1")

        XCTAssertTrue(requestedURLs[0].absoluteString.contains("/projects/p%2F1/files/content?"))
        XCTAssertTrue(requestedURLs[0].absoluteString.contains("path=docs%2Fa%20b%26c.txt"))
        XCTAssertTrue(requestedURLs[1].absoluteString.contains("projectId=p%2F1"))
        XCTAssertTrue(requestedURLs[1].absoluteString.contains("agentId=a%261"))
        XCTAssertTrue(requestedURLs[1].absoluteString.contains("allAgents=true"))
        XCTAssertTrue(requestedURLs[2].absoluteString.contains("project_id=p%2F1"))
    }

    private func makeClient(
        handler: @escaping (URLRequest) throws -> (HTTPURLResponse, Data)
    ) -> HubClient {
        HubMobileURLProtocol.handler = handler
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [HubMobileURLProtocol.self]
        return HubClient(
            baseURL: URL(string: "https://hub.example.com")!,
            token: "token",
            session: URLSession(configuration: configuration)
        )
    }

    private static func requestBody(_ request: URLRequest) -> Data? {
        if let body = request.httpBody { return body }
        guard let stream = request.httpBodyStream else { return nil }
        stream.open()
        defer { stream.close() }
        let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: 4_096)
        defer { buffer.deallocate() }
        var data = Data()
        while true {
            let count = stream.read(buffer, maxLength: 4_096)
            if count <= 0 { break }
            data.append(buffer, count: count)
        }
        return data
    }

    private static func jsonResponse(_ json: String) -> (HTTPURLResponse, Data) {
        (
            HTTPURLResponse(
                url: URL(string: "https://hub.example.com")!,
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )!,
            Data(json.utf8)
        )
    }
}

private final class HubMobileURLProtocol: URLProtocol {
    static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        do {
            guard let handler = Self.handler else { throw HubClientError.transport("missing mock handler") }
            let (response, data) = try handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}
}
