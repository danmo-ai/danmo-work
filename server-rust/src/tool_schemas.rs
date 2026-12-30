use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use agent_core::ToolClassification;
use agent_runtime::{RunError, ToolApprovalRequirement, ToolHandler, ToolResult};
use agent_tool_registry::ToolDescriptor;
use async_trait::async_trait;
use danmo_agent::{AgentError, EmbeddedAgent};
use model_client::Tool;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const CANONICAL_SCHEMAS_JSON: &str = include_str!("canonical_tool_schemas.json");

#[derive(Deserialize)]
struct CanonicalSchema {
    description: Option<String>,
    parameters: Value,
}

static CANONICAL_SCHEMAS: OnceLock<BTreeMap<String, Tool>> = OnceLock::new();

fn canonical_schemas() -> &'static BTreeMap<String, Tool> {
    CANONICAL_SCHEMAS.get_or_init(|| {
        let raw: BTreeMap<String, CanonicalSchema> = serde_json::from_str(CANONICAL_SCHEMAS_JSON)
            .expect("canonical tool schema JSON is valid");
        raw.into_iter()
            .map(|(name, schema)| {
                (
                    name.clone(),
                    Tool {
                        name,
                        description: schema.description,
                        parameters: schema.parameters,
                    },
                )
            })
            .collect()
    })
}

pub fn canonical_schema(name: &str) -> Option<Tool> {
    canonical_schemas().get(name).cloned()
}

struct CanonicalSchemaHandler {
    inner: Arc<dyn ToolHandler>,
}

#[async_trait]
impl ToolHandler for CanonicalSchemaHandler {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn approval_requirement(
        &self,
        arguments: &Value,
        context: &agent_core::ToolContext,
    ) -> Option<ToolApprovalRequirement> {
        self.inner.approval_requirement(arguments, context)
    }

    fn describe(&self, arguments: &Value) -> String {
        self.inner.describe(arguments)
    }

    fn schema(&self) -> Tool {
        canonical_schema(self.inner.name()).unwrap_or_else(|| self.inner.schema())
    }

    fn risk_high(&self) -> bool {
        self.inner.risk_high()
    }

    fn classification(&self) -> ToolClassification {
        self.inner.classification()
    }

    async fn execute(
        &self,
        arguments: Value,
        context: &agent_core::ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        self.inner.execute(arguments, context, cancellation).await
    }
}

pub fn wrap_handler(handler: Arc<dyn ToolHandler>) -> Arc<dyn ToolHandler> {
    if canonical_schema(handler.name()).is_some() {
        Arc::new(CanonicalSchemaHandler { inner: handler })
    } else {
        handler
    }
}

/// Register a local tool using the canonical schema for model calls and tool
/// catalog descriptors.
pub fn register_tool(
    agent: &EmbeddedAgent,
    descriptor: ToolDescriptor,
    handler: Arc<dyn ToolHandler>,
) -> Result<ToolDescriptor, AgentError> {
    let wrapped = wrap_handler(handler);
    let mut descriptor = descriptor;
    if let Some(schema) = canonical_schema(&descriptor.name) {
        if let Some(description) = schema.description {
            descriptor.description = description;
        }
        descriptor.parameters = schema.parameters;
    }
    agent.register_tool(descriptor, wrapped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_schema_tool_set() {
        let schemas = canonical_schemas();
        assert_eq!(schemas.len(), 33);
        assert!(schemas.contains_key("workspace_list"));
        assert_eq!(schemas["exec_shell"].name, "exec_shell");
        assert!(schemas["apply_patch"]
            .description
            .as_deref()
            .unwrap_or_default()
            .contains("*** Begin Patch"));
        assert!(schemas["edit"].parameters["properties"]["replaceAll"]
            .get("default")
            .is_none());
        assert_eq!(
            schemas["table_list"].parameters["properties"]["scope"]["enum"],
            serde_json::json!(["user", "project", "agent"])
        );
    }
}
