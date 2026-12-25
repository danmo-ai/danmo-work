import Foundation
import XCTest
@testable import DanmoHubClient

final class HubClientTests: XCTestCase {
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
}
