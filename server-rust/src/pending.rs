use crate::product::{new_id, now, ProductError, ProductManager, ProductStore, SendMessageRequest};
use agent_core::AgentAttachment;
pub use agent_store::ProductPendingMessage;
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EnqueuePendingRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub content: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub attachments: Vec<AgentAttachment>,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub agent_id: String,
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub model_id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdatePendingRequest {
    pub content: Option<String>,
    pub attachments: Option<Vec<AgentAttachment>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReorderPendingRequest {
    #[serde(default, deserialize_with = "crate::json::null_to_default")]
    pub ids: Vec<String>,
}

impl ProductStore {
    fn inbox(&self) -> Result<&agent_store::SqliteRunStore, ProductError> {
        self.runtime
            .get()
            .map(AsRef::as_ref)
            .ok_or_else(|| ProductError::Invalid("runtime unavailable".into()))
    }
    pub fn list_pending(&self, session: &str) -> Result<Vec<ProductPendingMessage>, ProductError> {
        if self.runtime.get().is_none() {
            // Offline legacy import inspection.
            let conn = self.conn.lock().expect("product store lock");
            let mut stmt=conn.prepare("SELECT id,session_id,content,attachments_json,position,status,agent_id,model_id,created_at,updated_at FROM product_pending_messages WHERE session_id=?1 ORDER BY position")?;
            let rows = stmt.query_map([session], agent_store::pending_from_row)?;
            return Ok(rows.collect::<Result<Vec<_>, _>>()?);
        }
        Ok(self.inbox()?.list_pending(session)?)
    }
    pub fn demote_steering(&self, session: &str) -> Result<(), ProductError> {
        Ok(self.inbox()?.demote_steering(session)?)
    }
}

impl ProductManager {
    pub fn list_pending(
        &self,
        session_id: &str,
    ) -> Result<Vec<ProductPendingMessage>, ProductError> {
        self.store.list_pending(session_id)
    }

    pub async fn enqueue_pending(
        &self,
        session_id: &str,
        request: EnqueuePendingRequest,
    ) -> Result<ProductPendingMessage, ProductError> {
        let attachments = crate::attachments::normalize_user_attachments(&request.attachments)
            .map_err(ProductError::Invalid)?;
        if request.content.trim().is_empty() && attachments.is_empty() {
            return Err(ProductError::Invalid(
                "content or attachments required".into(),
            ));
        }
        self.require_open_session(session_id)?;
        let timestamp = now();
        let position = self
            .store
            .list_pending(session_id)?
            .iter()
            .map(|message| message.position)
            .max()
            .unwrap_or(0)
            + 1;
        let message = ProductPendingMessage {
            id: new_id("pending"),
            session_id: session_id.into(),
            content: if request.content.trim().is_empty() {
                "[Image attachment]".into()
            } else {
                request.content.trim().into()
            },
            attachments,
            position,
            status: "queued".into(),
            agent_id: request.agent_id,
            model_id: request.model_id,
            created_at: timestamp.clone(),
            updated_at: timestamp,
        };
        self.agent.runtime_store().create_pending(&message)?;
        if self.store.active_turn(session_id)?.is_none() {
            let this = self.clone();
            let session_id = session_id.to_owned();
            tokio::spawn(async move {
                this.drain_pending_queue(&session_id).await;
            });
        }
        Ok(message)
    }

    pub fn update_pending_message(
        &self,
        session_id: &str,
        id: &str,
        request: UpdatePendingRequest,
    ) -> Result<ProductPendingMessage, ProductError> {
        let mut message = self.pending_for_session(session_id, id)?;
        if message.status != "queued" {
            return Err(ProductError::Invalid(
                "pending message is not editable".into(),
            ));
        }
        if let Some(content) = request.content {
            message.content = content.trim().into();
        }
        if let Some(attachments) = request.attachments {
            message.attachments = crate::attachments::normalize_user_attachments(&attachments)
                .map_err(ProductError::Invalid)?;
        }
        if message.content.trim().is_empty() && message.attachments.is_empty() {
            return Err(ProductError::Invalid(
                "content or attachments required".into(),
            ));
        }
        message.updated_at = now();
        self.agent.runtime_store().update_pending(&message)?;
        Ok(message)
    }

    pub fn delete_pending_message(&self, session_id: &str, id: &str) -> Result<(), ProductError> {
        self.pending_for_session(session_id, id)?;
        Ok(self.agent.runtime_store().delete_pending(id)?)
    }

    pub fn clear_pending_messages(&self, session_id: &str) -> Result<(), ProductError> {
        Ok(self.agent.runtime_store().clear_pending(session_id)?)
    }

    pub fn reorder_pending_messages(
        &self,
        session_id: &str,
        ids: &[String],
    ) -> Result<Vec<ProductPendingMessage>, ProductError> {
        if !ids.is_empty() {
            self.agent
                .runtime_store()
                .reorder_pending(session_id, ids)?;
        }
        self.store.list_pending(session_id)
    }

    pub async fn steer_pending(
        &self,
        session_id: &str,
        id: &str,
    ) -> Result<Vec<ProductPendingMessage>, ProductError> {
        self.require_open_session(session_id)?;
        let mut message = self.pending_for_session(session_id, id)?;
        if message.status != "queued" && message.status != "steering" {
            return Err(ProductError::Invalid(
                "pending message is not steerable".into(),
            ));
        }
        let mut ids = vec![id.to_owned()];
        ids.extend(
            self.store
                .list_pending(session_id)?
                .into_iter()
                .filter(|item| item.id != id)
                .map(|item| item.id),
        );
        self.agent
            .runtime_store()
            .reorder_pending(session_id, &ids)?;
        if self.store.active_turn(session_id)?.is_some() {
            message.status = "steering".into();
            message.updated_at = now();
            self.agent.runtime_store().update_pending(&message)?;
        } else {
            self.store.demote_steering(session_id)?;
            self.drain_pending_queue(session_id).await;
        }
        self.store.list_pending(session_id)
    }

    pub async fn drain_pending_queue(&self, session_id: &str) {
        let _drain = self.pending_drain.lock().await;
        if self.require_open_session(session_id).is_err() {
            return;
        }
        match self.agent.runtime_store().requires_verification(session_id) {
            Ok(false) => (),
            Ok(true) => return,
            Err(error) => {
                tracing::warn!(%error,%session_id,"cannot verify previous operation");
                return;
            }
        }
        let message = match self.agent.runtime_store().pending_front(session_id) {
            Ok(Some(message)) => message,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, %session_id, "pending queue pop failed");
                return;
            }
        };
        let result = self
            .start_queued_turn(
                session_id,
                Some(message.id.clone()),
                SendMessageRequest {
                    user_input: message.content.clone(),
                    agent_id: message.agent_id.clone(),
                    model_id: message.model_id.clone(),
                    attachments: message.attachments.clone(),
                    snapshot_paths: vec![],
                },
            )
            .await;
        if let Err(error) = result {
            tracing::warn!(%error,pending_id=%message.id,"pending turn not admitted");
        }
    }

    fn pending_for_session(
        &self,
        session_id: &str,
        id: &str,
    ) -> Result<ProductPendingMessage, ProductError> {
        let message = self
            .agent
            .runtime_store()
            .pending(id)
            .map_err(|_| ProductError::NotFound("record not found".into()))?;
        if message.session_id != session_id {
            return Err(ProductError::NotFound("pending message not found".into()));
        }
        Ok(message)
    }
}
