import SwiftUI

struct SessionPlanView: View {
    let rows: [TimelineRow]

    private var snapshot: (name: String, overview: String, plan: String, todos: [PlanTodo])? {
        let cards = rows.flatMap { row -> [ToolCard] in
            if case .tools(_, let cards) = row { return cards }
            return []
        }
        for card in cards.reversed() where ["create_plan", "update_plan", "todowrite"].contains(card.name) {
            guard let data = card.input.data(using: .utf8),
                  let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { continue }
            let input = object["input"] as? [String: Any] ?? object
            let todos = (input["todos"] as? [[String: Any]] ?? []).enumerated().map { index, item in
                PlanTodo(
                    id: "\(card.callId)-\(index)",
                    title: (item["title"] ?? item["content"] ?? item["task"] ?? "待办") as? String ?? "待办",
                    status: item["status"] as? String ?? "pending"
                )
            }
            let name = input["name"] as? String ?? ""
            let overview = input["overview"] as? String ?? ""
            let plan = input["plan"] as? String ?? ""
            if !name.isEmpty || !overview.isEmpty || !plan.isEmpty || !todos.isEmpty {
                return (name, overview, plan, todos)
            }
        }
        return nil
    }

    var body: some View {
        ScrollView {
            if let snapshot {
                VStack(alignment: .leading, spacing: 20) {
                    if !snapshot.name.isEmpty { Text(snapshot.name).font(.title2.bold()) }
                    if !snapshot.overview.isEmpty { MarkdownContentView(text: snapshot.overview) }
                    if !snapshot.plan.isEmpty { MarkdownContentView(text: snapshot.plan) }
                    if !snapshot.todos.isEmpty {
                        VStack(alignment: .leading, spacing: 12) {
                            Text("待办").font(.headline)
                            ForEach(snapshot.todos) { todo in
                                Label(todo.title, systemImage: todo.symbol)
                                    .foregroundStyle(todo.color)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                            }
                        }
                    }
                }
                .frame(maxWidth: 720, alignment: .leading)
                .frame(maxWidth: .infinity)
                .padding()
            } else {
                ContentUnavailableView(
                    "暂无计划",
                    systemImage: "checklist",
                    description: Text("Agent 创建或更新计划后，会在这里同步显示。")
                )
            }
        }
        .background(Color(.systemGroupedBackground))
    }
}

private struct PlanTodo: Identifiable {
    let id: String
    let title: String
    let status: String

    var symbol: String {
        switch status {
        case "completed": "checkmark.circle.fill"
        case "in_progress": "arrow.triangle.2.circlepath"
        case "cancelled": "slash.circle"
        default: "circle"
        }
    }

    var color: Color {
        switch status {
        case "completed": .green
        case "in_progress": .accentColor
        case "cancelled": .secondary
        default: .primary
        }
    }
}
