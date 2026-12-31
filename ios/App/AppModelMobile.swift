import Foundation

@MainActor
extension AppModel {
    func loadComposerOptions() async {
        guard let client else { return }
        async let agentResult = try? client.agents()
        async let modelResult = try? client.enabledModels()
        if let loaded = await agentResult {
            agents = loaded
            if !primaryAgents.contains(where: { $0.id == selectedAgentID }) {
                selectedAgentID = primaryAgents.first?.id ?? ""
            }
        }
        if let loaded = await modelResult {
            models = loaded.filter(\.enabled)
            if !models.contains(where: { $0.id == selectedModelID }) {
                selectedModelID = models.first?.id ?? ""
                selectedEffort = selectedModel?.availableEfforts.contains("medium") == true
                    ? "medium" : (selectedModel?.availableEfforts.first ?? "")
            }
        }
    }

    func startSession(prompt: String) async {
        let text = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (!text.isEmpty || !attachments.isEmpty), let client, let project = selectedProject else { return }
        error = ""
        guard !selectedAgentID.isEmpty else {
            error = "请选择一个 Agent"
            return
        }
        busy = true
        defer { busy = false }
        do {
            let session = try await client.createSession(
                content: text,
                projectId: project.id,
                agentId: selectedAgentID,
                modelId: composerModelID,
                title: "",
                planMode: planMode,
                attachments: attachments
            )
            sessions.insert(session, at: 0)
            draft = ""
            attachments = []
            selectedSessionID = session.id
            // Workspace's selection observer opens the session exactly once.
        } catch {
            self.error = error.localizedDescription
        }
    }

    func setPlanMode(_ enabled: Bool) async {
        planMode = enabled
        guard let client, let session = selectedSession else { return }
        do {
            selectedSession = try await client.updateSession(sessionId: session.id, planMode: enabled)
        } catch {
            self.error = error.localizedDescription
        }
    }

    func loadPendingMessages() async {
        guard let client, let session = selectedSession else {
            pendingMessages = []
            return
        }
        do {
            pendingMessages = try await client.pendingMessages(sessionId: session.id)
                .sorted { $0.position < $1.position }
        } catch {
            // Older PC builds may not expose the queue; keep chat usable.
            pendingMessages = []
        }
    }

    func deletePending(_ pending: HubPendingMessage) async {
        guard let client, let session = selectedSession else { return }
        do {
            try await client.deletePending(sessionId: session.id, pendingId: pending.id)
            pendingMessages.removeAll { $0.id == pending.id }
        } catch {
            self.error = error.localizedDescription
        }
    }

    func steerPending(_ pending: HubPendingMessage) async {
        guard let client, let session = selectedSession else { return }
        do {
            _ = try await client.steerPending(sessionId: session.id, pendingId: pending.id)
            pendingMessages.removeAll { $0.id == pending.id }
            notice = "已发送给正在运行的 Agent"
        } catch {
            self.error = error.localizedDescription
        }
    }

    func refreshActivity() async {
        guard let client else { return }
        do { activities = try await client.sessionActivity() }
        catch {
            // Auxiliary status: keep the last known activity instead of
            // turning a transient polling failure into a banner.
        }
    }

    func renameSession(_ session: HubSession, title: String) async {
        guard let client, !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        do {
            let updated = try await client.updateSession(sessionId: session.id, title: title)
            if let index = sessions.firstIndex(where: { $0.id == session.id }) { sessions[index] = updated }
            if selectedSession?.id == session.id { selectedSession = updated }
        } catch {
            self.error = error.localizedDescription
        }
    }

    func setSessionArchived(_ session: HubSession, archived: Bool) async {
        guard let client else { return }
        do {
            _ = try await client.setSessionArchived(sessionId: session.id, archived: archived)
            sessions.removeAll { $0.id == session.id }
            if selectedSessionID == session.id {
                selectedSessionID = nil
                selectedSession = nil
                timeline = TimelineSnapshot()
            }
        } catch {
            self.error = error.localizedDescription
        }
    }

    func deleteSession(_ session: HubSession) async {
        guard let client else { return }
        do {
            try await client.deleteSession(sessionId: session.id)
            sessions.removeAll { $0.id == session.id }
            if selectedSessionID == session.id {
                selectedSessionID = nil
                selectedSession = nil
                timeline = TimelineSnapshot()
            }
        } catch {
            self.error = error.localizedDescription
        }
    }

    func createProject(name: String, directory: String) async {
        guard let client, !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        do {
            let project = try await client.createProject(name: name, directory: directory)
            projects.append(project)
            projects.sort { $0.name.localizedCompare($1.name) == .orderedAscending }
            selectedProjectID = project.id
        } catch {
            self.error = error.localizedDescription
        }
    }

    func renameProject(_ project: HubProject, name: String, directory: String) async {
        guard let client, !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        do {
            let updated = try await client.updateProject(projectId: project.id, name: name, directory: directory)
            if let index = projects.firstIndex(where: { $0.id == project.id }) { projects[index] = updated }
            if selectedProject?.id == project.id { selectedProject = updated }
        } catch {
            self.error = error.localizedDescription
        }
    }

    func deleteProject(_ project: HubProject) async {
        guard let client else { return }
        do {
            try await client.deleteProject(projectId: project.id)
            projects.removeAll { $0.id == project.id }
            if selectedProjectID == project.id {
                selectedProjectID = nil
                selectedProject = nil
                selectedSessionID = nil
                selectedSession = nil
                sessions = []
                timeline = TimelineSnapshot()
            }
        } catch {
            self.error = error.localizedDescription
        }
    }
}
