//! Canonical action builders shared by product surfaces.
//!
//! These encode the host action rules from `danmo-ui/docs/design-system.md`
//! (section 4.2.1): page-level chrome is 28px ghost, row actions are 24px
//! icon buttons with a required accessible label/tooltip, and dialog footers
//! are right-aligned with Cancel on the left and the primary action on the right.

use danmo_ui::egui::Ui;
use danmo_ui::prelude::*;

/// Page-level header utility action (28px ghost).
pub fn page_action<'a>(label: &'a str) -> Button<'a> {
    Button::ghost(label)
}

/// Page-level back action (28px ghost with the canonical chevron icon).
pub fn page_back<'a>(label: &'a str) -> Button<'a> {
    Button::ghost(label).icon(Icon::ChevronLeft)
}

/// Compact icon action for list rows, cards and panel toolbars (24px ghost).
/// The label is both the accessible name and the default tooltip.
pub fn row_action<'a>(icon: Icon, label: &'a str) -> IconButton<'a> {
    IconButton::new(icon, label).size(ControlSize::Small)
}

/// Destructive compact icon action: danger ink, same tooltip contract.
pub fn row_danger<'a>(icon: Icon, label: &'a str) -> IconButton<'a> {
    IconButton::new(icon, label)
        .variant(ButtonVariant::Danger)
        .size(ControlSize::Small)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogAction {
    None,
    Cancel,
    Confirm,
}

/// Standard dialog footer: right-aligned [Cancel] [Confirm], with loading and
/// disabled state carried by the primary action.
pub fn dialog_footer(
    ui: &mut Ui,
    cancel_label: &str,
    confirm_label: &str,
    enabled: bool,
    danger: bool,
    loading: bool,
) -> DialogAction {
    let mut action = DialogAction::None;
    ui.horizontal(|ui| {
        ui.with_layout(
            danmo_ui::egui::Layout::right_to_left(danmo_ui::egui::Align::Center),
            |ui| {
                let confirm = if danger {
                    Button::danger(confirm_label)
                } else {
                    Button::primary(confirm_label)
                };
                if confirm.enabled(enabled).loading(loading).show(ui).clicked() {
                    action = DialogAction::Confirm;
                }
                ui.add_space(8.0);
                if Button::new(cancel_label).show(ui).clicked() {
                    action = DialogAction::Cancel;
                }
            },
        );
    });
    action
}
