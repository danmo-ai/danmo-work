//! Product-specific Agent workflow primitives.
//!
//! Generic themed surfaces and Composer live in danmo-ui. These widgets encode
//! chat and tool activity, which remain product concerns.
mod actions;
mod composer;
mod composer_pickers;
mod composer_queue;
mod message;
mod request;
mod tool_card;
mod window_chrome;

pub use actions::{dialog_footer, page_action, page_back, row_action, row_danger, DialogAction};
pub use composer::{Composer, ComposerResult};
pub use composer_pickers::{expert_picker, skill_picker, PickerResult};
pub use composer_queue::{pending_queue, PendingUiAction};
pub use message::{MessageBubble, MessageRole};
pub use request::{request_row, RequestKind, RequestOutcome, RequestReply, RequestView};
pub use tool_card::{ToolCard, ToolCardResult, ToolStatus};
pub use window_chrome::traffic_lights;
