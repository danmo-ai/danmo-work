use std::sync::Arc;

use agent_core::RunResolveContext;
use agent_runtime::{ApprovalHandler, ApprovalOutcome};
use async_trait::async_trait;
use danmo_agent::{ApprovalFactory, WeakEmbeddedAgent};
use tokio_util::sync::CancellationToken;

use crate::product::{new_id, ProductApproval, ProductError, ProductManager, ProductStore};

#[derive(Clone)]
pub struct ProductApprovalFactory {
    store: Arc<ProductStore>,
    agent: Option<WeakEmbeddedAgent>,
}
impl ProductApprovalFactory {
    pub fn new(store: Arc<ProductStore>) -> Self {
        Self { store, agent: None }
    }
    pub fn with_agent(mut self, agent: &danmo_agent::EmbeddedAgent) -> Self {
        self.agent = Some(agent.downgrade());
        self
    }
}
impl ApprovalFactory for ProductApprovalFactory {
    fn for_run(&self, context: &RunResolveContext, run_id: &str) -> Arc<dyn ApprovalHandler> {
        Arc::new(ProductApprovalHandler {
            store: self.store.clone(),
            agent: self.agent.clone(),
            context: context.clone(),
            run_id: run_id.into(),
            notifications: self.store.approval_notifications(),
        })
    }
}

struct ProductApprovalHandler {
    store: Arc<ProductStore>,
    agent: Option<WeakEmbeddedAgent>,
    context: RunResolveContext,
    run_id: String,
    notifications: tokio::sync::watch::Sender<u64>,
}
impl ProductApprovalHandler {
    fn expire_pending_approval(&self, approval_id: &str) {
        let Ok(approval) = self.store.approval(approval_id) else {
            return;
        };
        if !approval.status.is_empty() && approval.status != "pending" {
            return;
        }
        if let Err(error) = self.store.update_approval_status(approval_id, "expired") {
            tracing::warn!(%error, %approval_id, "failed to expire abandoned approval");
            return;
        }
        if let Some(agent) = &self.agent {
            if let Err(error) =
                agent.record_permission_decision(&self.run_id, approval_id, false, "once")
            {
                tracing::warn!(%error, %approval_id, "failed to publish expired approval decision");
            }
        }
    }
}

#[async_trait]
impl ApprovalHandler for ProductApprovalHandler {
    fn abandon_approval(&self, approval_id: &str) {
        self.expire_pending_approval(approval_id);
    }

    async fn create_approval(
        &self,
        tool: &str,
        description: &str,
    ) -> Result<String, agent_runtime::RunError> {
        let id = new_id("appr");
        self.store
            .create_approval(&ProductApproval {
                id: id.clone(),
                session_id: self.context.external_session_id.clone(),
                turn_id: self.context.external_turn_id.clone(),
                agent_run_id: self.run_id.clone(),
                tool_name: tool.into(),
                description: description.into(),
                status: "pending".into(),
                created_at: crate::product::now(),
                decided_at: None,
            })
            .map_err(|error| agent_runtime::RunError::Tool(error.to_string()))?;
        Ok(id)
    }
    async fn wait_approval(
        &self,
        approval_id: &str,
        cancellation: CancellationToken,
    ) -> Result<bool, agent_runtime::RunError> {
        let mut notifications = self.notifications.subscribe();
        loop {
            let approval = self
                .store
                .approval(approval_id)
                .map_err(|error| agent_runtime::RunError::Tool(error.to_string()))?;
            if approval.status != "pending" {
                return Ok(approval.status == "approved");
            }
            tokio::select! {
                _ = cancellation.cancelled() => {
                    self.expire_pending_approval(approval_id);
                    return Err(agent_runtime::RunError::Cancelled);
                }
                result = notifications.changed() => {
                    result.map_err(|error| agent_runtime::RunError::Tool(error.to_string()))?;
                }
            }
        }
    }
    async fn wait_approval_outcome(
        &self,
        approval_id: &str,
        cancellation: CancellationToken,
    ) -> Result<ApprovalOutcome, agent_runtime::RunError> {
        let approved = self.wait_approval(approval_id, cancellation).await?;
        let scope = if approved {
            self.store.approval_scope(approval_id)
        } else {
            "once".into()
        };
        Ok(ApprovalOutcome { approved, scope })
    }
}

impl ProductManager {
    pub fn decide_approval(&self, approval_id: &str, approved: bool) -> Result<(), ProductError> {
        self.decide_approval_with_scope(approval_id, approved, "once")
    }
    pub fn decide_approval_with_scope(
        &self,
        approval_id: &str,
        approved: bool,
        scope: &str,
    ) -> Result<(), ProductError> {
        let approval = self.store.approval(approval_id)?;
        if approval_id.starts_with("approval-") && approval.status != "expired" {
            let scope = if scope.trim().is_empty() {
                "once"
            } else {
                scope.trim()
            };
            if self
                .agent
                .signal(
                    approval_id,
                    "approval",
                    serde_json::json!({"approved":approved,"scope":scope}),
                )
                .map_err(|e| ProductError::Conflict(e.to_string()))?
            {
                return Ok(());
            }
        }
        if !approval.status.is_empty() && approval.status != "pending" {
            // Already decided — ignore repeat clicks from stale UI after reload.
            return Ok(());
        }
        let scope = if scope.trim().is_empty() {
            "once"
        } else {
            scope.trim()
        };
        let status = if approved { "approved" } else { "rejected" };
        if !self.store.decide_once(approval_id, status, Some(scope))? {
            return Err(ProductError::Conflict("approval already decided".into()));
        }
        self.agent.record_permission_decision(
            &approval.agent_run_id,
            approval_id,
            approved,
            scope,
        )?;
        Ok(())
    }
    pub fn pending_approvals(&self) -> Result<Vec<ProductApproval>, ProductError> {
        self.store.pending_approvals()
    }
    pub fn expire_pending_approvals(&self) -> Result<usize, ProductError> {
        let pending = self.store.pending_approvals()?;
        for approval in &pending {
            self.store.update_approval_status(&approval.id, "expired")?;
            self.agent.record_permission_decision(
                &approval.agent_run_id,
                &approval.id,
                false,
                "once",
            )?;
        }
        Ok(pending.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::{now, ProductApproval};

    #[test]
    fn approval_scope_is_remembered_and_defaults_to_once() {
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let approval = ProductApproval {
            id: "appr-1".into(),
            session_id: "s".into(),
            turn_id: "t".into(),
            agent_run_id: "r".into(),
            tool_name: "web_fetch".into(),
            description: "fetch".into(),
            status: "pending".into(),
            created_at: now(),
            decided_at: None,
        };
        store.create_approval(&approval).unwrap();
        assert_eq!(store.approval_scope("appr-1"), "once");
        store.set_approval_scope("appr-1", "session");
        store.update_approval_status("appr-1", "approved").unwrap();
        assert_eq!(store.approval_scope("appr-1"), "session");
    }
}
