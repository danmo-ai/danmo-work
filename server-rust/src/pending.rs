use std::sync::Arc;

use agent_core::{AgentAttachment, RunResolveContext};
use danmo_agent::SteerFactory;
use model_client::Message;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::product::{new_id, now, ProductError, ProductManager, ProductStore, SendMessageRequest};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProductPendingMessage {
    pub id: String,
    pub session_id: String,
    pub content: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AgentAttachment>,
    pub position: i64,
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model_id: String,
    pub created_at: String,
    pub updated_at: String,
}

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
    pub fn create_pending(&self, message: &ProductPendingMessage) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "INSERT INTO product_pending_messages(id, session_id, content, attachments_json, position, status, agent_id, model_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                message.id,
                message.session_id,
                message.content,
                serde_json::to_string(&message.attachments)?,
                message.position,
                message.status,
                message.agent_id,
                message.model_id,
                message.created_at,
                message.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn pending(&self, id: &str) -> Result<ProductPendingMessage, ProductError> {
        self.conn
            .lock()
            .expect("product store lock")
            .query_row(
                "SELECT id, session_id, content, attachments_json, position, status, agent_id, model_id, created_at, updated_at FROM product_pending_messages WHERE id = ?1",
                [id],
                pending_from_row,
            )
            .optional()?
            .ok_or_else(|| ProductError::NotFound(format!("pending message {id}")))
    }

    pub fn list_pending(
        &self,
        session_id: &str,
    ) -> Result<Vec<ProductPendingMessage>, ProductError> {
        let conn = self.conn.lock().expect("product store lock");
        let mut statement = conn.prepare(
            "SELECT id, session_id, content, attachments_json, position, status, agent_id, model_id, created_at, updated_at FROM product_pending_messages WHERE session_id = ?1 AND status IN ('queued', 'steering') ORDER BY position, created_at",
        )?;
        let rows = statement.query_map([session_id], pending_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn update_pending(&self, message: &ProductPendingMessage) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_pending_messages SET content = ?2, attachments_json = ?3, position = ?4, status = ?5, agent_id = ?6, model_id = ?7, updated_at = ?8 WHERE id = ?1",
            params![
                message.id,
                message.content,
                serde_json::to_string(&message.attachments)?,
                message.position,
                message.status,
                message.agent_id,
                message.model_id,
                message.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_pending(&self, id: &str) -> Result<(), ProductError> {
        self.conn
            .lock()
            .expect("product store lock")
            .execute("DELETE FROM product_pending_messages WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn clear_pending(&self, session_id: &str) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "DELETE FROM product_pending_messages WHERE session_id = ?1 AND status IN ('queued', 'steering')",
            [session_id],
        )?;
        Ok(())
    }

    pub fn reorder_pending(&self, session_id: &str, ids: &[String]) -> Result<(), ProductError> {
        let mut conn = self.conn.lock().expect("product store lock");
        let tx = conn.transaction()?;
        for (index, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE product_pending_messages SET position = ?3, updated_at = ?4 WHERE id = ?1 AND session_id = ?2 AND status IN ('queued', 'steering')",
                params![id, session_id, index as i64 + 1, now()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn pop_pending_front(
        &self,
        session_id: &str,
    ) -> Result<Option<ProductPendingMessage>, ProductError> {
        let mut conn = self.conn.lock().expect("product store lock");
        let tx = conn.transaction()?;
        let selected = tx
            .query_row(
                "SELECT id, session_id, content, attachments_json, position, status, agent_id, model_id, created_at, updated_at FROM product_pending_messages WHERE session_id = ?1 AND status = 'queued' ORDER BY position, created_at LIMIT 1",
                [session_id],
                pending_from_row,
            )
            .optional()?;
        let Some(mut message) = selected else {
            return Ok(None);
        };
        message.status = "sending".into();
        message.updated_at = now();
        tx.execute(
            "UPDATE product_pending_messages SET status = 'sending', updated_at = ?2 WHERE id = ?1 AND status = 'queued'",
            params![message.id, message.updated_at],
        )?;
        tx.commit()?;
        Ok(Some(message))
    }

    pub fn claim_steering(
        &self,
        session_id: &str,
    ) -> Result<Vec<ProductPendingMessage>, ProductError> {
        let mut conn = self.conn.lock().expect("product store lock");
        let tx = conn.transaction()?;
        let messages = {
            let mut statement = tx.prepare(
                "SELECT id, session_id, content, attachments_json, position, status, agent_id, model_id, created_at, updated_at FROM product_pending_messages WHERE session_id = ?1 AND status = 'steering' ORDER BY position, created_at",
            )?;
            let rows = statement.query_map([session_id], pending_from_row)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if !messages.is_empty() {
            tx.execute(
                "DELETE FROM product_pending_messages WHERE session_id = ?1 AND status = 'steering'",
                [session_id],
            )?;
        }
        tx.commit()?;
        Ok(messages)
    }

    pub fn demote_steering(&self, session_id: &str) -> Result<(), ProductError> {
        self.conn.lock().expect("product store lock").execute(
            "UPDATE product_pending_messages SET status = 'queued', updated_at = ?2 WHERE session_id = ?1 AND status = 'steering'",
            params![session_id, now()],
        )?;
        Ok(())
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
        self.store
            .session(session_id)
            .map_err(|_| ProductError::NotFound("record not found".into()))?;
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
        self.store.create_pending(&message)?;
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
        self.store.update_pending(&message)?;
        Ok(message)
    }

    pub fn delete_pending_message(&self, session_id: &str, id: &str) -> Result<(), ProductError> {
        self.pending_for_session(session_id, id)?;
        self.store.delete_pending(id)
    }

    pub fn clear_pending_messages(&self, session_id: &str) -> Result<(), ProductError> {
        self.store.clear_pending(session_id)
    }

    pub fn reorder_pending_messages(
        &self,
        session_id: &str,
        ids: &[String],
    ) -> Result<Vec<ProductPendingMessage>, ProductError> {
        if !ids.is_empty() {
            self.store.reorder_pending(session_id, ids)?;
        }
        self.store.list_pending(session_id)
    }

    pub async fn steer_pending(
        &self,
        session_id: &str,
        id: &str,
    ) -> Result<Vec<ProductPendingMessage>, ProductError> {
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
        self.store.reorder_pending(session_id, &ids)?;
        if self.store.active_turn(session_id)?.is_some() {
            message.status = "steering".into();
            message.updated_at = now();
            self.store.update_pending(&message)?;
        } else {
            self.store.demote_steering(session_id)?;
            self.drain_pending_queue(session_id).await;
        }
        self.store.list_pending(session_id)
    }

    pub async fn drain_pending_queue(&self, session_id: &str) {
        let _drain = self.pending_drain.lock().await;
        let message = match self.store.pop_pending_front(session_id) {
            Ok(Some(message)) => message,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, %session_id, "pending queue pop failed");
                return;
            }
        };
        let result = self
            .start_turn(
                session_id,
                SendMessageRequest {
                    user_input: message.content.clone(),
                    agent_id: message.agent_id.clone(),
                    model_id: message.model_id.clone(),
                    attachments: message.attachments.clone(),
                    snapshot_paths: vec![],
                },
            )
            .await;
        match result {
            Ok(_) => {
                if let Err(error) = self.store.delete_pending(&message.id) {
                    tracing::warn!(%error, pending_id = %message.id, "sent pending message delete failed");
                }
            }
            Err(error) => {
                tracing::warn!(%error, pending_id = %message.id, "pending turn start failed");
                let mut message = message;
                message.status = "queued".into();
                message.updated_at = now();
                if let Err(error) = self.store.update_pending(&message) {
                    tracing::warn!(%error, "failed pending message restore failed");
                }
            }
        }
    }

    fn pending_for_session(
        &self,
        session_id: &str,
        id: &str,
    ) -> Result<ProductPendingMessage, ProductError> {
        let message = self
            .store
            .pending(id)
            .map_err(|_| ProductError::NotFound("record not found".into()))?;
        if message.session_id != session_id {
            return Err(ProductError::NotFound("pending message not found".into()));
        }
        Ok(message)
    }
}

#[derive(Clone)]
pub struct ProductSteerFactory {
    store: Arc<ProductStore>,
}
impl ProductSteerFactory {
    pub fn new(store: Arc<ProductStore>) -> Self {
        Self { store }
    }
}
impl SteerFactory for ProductSteerFactory {
    fn for_run(&self, context: &RunResolveContext) -> Arc<dyn agent_runtime::SteerSource> {
        Arc::new(ProductSteerSource {
            store: self.store.clone(),
            session_id: context.external_session_id.clone(),
        })
    }
}

struct ProductSteerSource {
    store: Arc<ProductStore>,
    session_id: String,
}
impl agent_runtime::SteerSource for ProductSteerSource {
    fn claim(&self) -> Vec<Message> {
        match self.store.claim_steering(&self.session_id) {
            Ok(messages) => messages
                .into_iter()
                .map(|message| {
                    agent_runtime::user_message_with_attachments(
                        &message.content,
                        &message.attachments,
                    )
                })
                .collect(),
            Err(error) => {
                tracing::warn!(%error, session_id = %self.session_id, "soft steer claim failed");
                vec![]
            }
        }
    }
}

fn pending_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProductPendingMessage> {
    let attachments: String = row.get(3)?;
    Ok(ProductPendingMessage {
        id: row.get(0)?,
        session_id: row.get(1)?,
        content: row.get(2)?,
        attachments: serde_json::from_str(&attachments).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                3,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        position: row.get(4)?,
        status: row.get(5)?,
        agent_id: row.get(6)?,
        model_id: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}
