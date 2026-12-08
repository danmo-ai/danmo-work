//! Product-specific workflow primitives.
//!
//! These live in danmo-work, not danmo-ui: they encode agent chat and tool
//! activity, which are product concerns rather than shared design-system API.

mod composer;
mod message;
mod tool_card;

pub use composer::{Composer, ComposerResult};
pub use message::{MessageBubble, MessageRole};
pub use tool_card::{ToolCard, ToolCardResult, ToolStatus};
