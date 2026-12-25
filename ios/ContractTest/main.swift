import DanmoHubClient
import Foundation

// Compiled with: swiftc -I/-L not required; run via `swift ios/scripts/contract_test.swift`
// after DanmoHubClient is built. This file is invoked by contract_test.sh.

@main
struct ContractTest {
    static func main() async {
        do {
            try await run()
            print("contract ok")
        } catch {
            fputs("contract failed: \(error)\n", stderr)
            exit(1)
        }
    }

    static func run() async throws {
        let base = URL(string: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "http://127.0.0.1:8443")!
        let code = CommandLine.arguments.count > 2 ? CommandLine.arguments[2] : ""
        let paired = try await HubClient(baseURL: base).exchange(code: code)
        guard !paired.token.isEmpty else { throw HubClientError.decoding("missing token") }
        let client = HubClient(baseURL: base, token: paired.token)
        let projects = try await client.projects()
        guard projects.contains(where: { $0.id == "p1" }) else { throw HubClientError.decoding("missing project") }
        let sessions = try await client.sessions(projectId: "p1")
        guard sessions.contains(where: { $0.id == "s1" }) else { throw HubClientError.decoding("missing session") }
        let items = try await client.fullTimeline(sessionId: "s1")
        let snap = TimelineProjection.snapshot(items: items)
        guard snap.rows.contains(where: {
            if case .message(_, .user, let text) = $0 { return text == "看看登录失败" }
            return false
        }) else { throw HubClientError.decoding("missing user row") }
        let turn = try await client.sendMessage(sessionId: "s1", text: "继续")
        guard turn == "t2" else { throw HubClientError.decoding("send failed") }
        try await client.decide(approvalId: "ap1", approved: true, scope: "once")
        try await client.resolveAsk(askId: "ask1", answer: "main")
        print("paired device \(paired.deviceId) projects \(projects.count) rows \(snap.rows.count)")
    }
}
