//! Live form-control state (M3-55): the renderer's
//! current field values, checkedness, selections, focus
//! and caret, threaded into paint exactly as decoded
//! images are (M3-52). Initial values come from the DOM
//! (Gyre's `initial_control_value`); entries here override
//! them once the user (or an agent `type_text`) edits.

use std::collections::HashMap;

use spiral_dom::{Dom, NodeId};

/// Current window-form state for one painted page.
#[derive(Debug, Clone, Default)]
pub struct FormState {
    /// Edited values by control node (`<input>`/`<textarea>`).
    pub values: HashMap<NodeId, String>,
    /// Toggled checkedness by checkbox/radio node.
    pub checked: HashMap<NodeId, bool>,
    /// Selected option *value* by `<select>` node.
    pub selected: HashMap<NodeId, String>,
    /// Focused control, if any (Tab order is document order).
    pub focused: Option<NodeId>,
    /// Caret as a char index into the focused control's value.
    pub caret: usize,
}

impl FormState {
    /// Current value: the edited override, else the DOM
    /// initial value.
    #[must_use]
    pub fn value(&self, dom: &Dom, node_id: NodeId) -> String {
        self.values
            .get(&node_id)
            .cloned()
            .unwrap_or_else(|| spiral_gyre::initial_control_value(dom, node_id))
    }

    /// Current checkedness: the toggled override, else the
    /// `checked` attribute's presence.
    #[must_use]
    pub fn is_checked(&self, dom: &Dom, node_id: NodeId) -> bool {
        self.checked
            .get(&node_id)
            .copied()
            .unwrap_or_else(|| dom.get_attribute(node_id, "checked").is_some())
    }

    /// Current selected option value for a `<select>`.
    #[must_use]
    pub fn selected_value(&self, dom: &Dom, node_id: NodeId) -> String {
        self.selected
            .get(&node_id)
            .cloned()
            .unwrap_or_else(|| spiral_gyre::selected_option_value(dom, node_id))
    }

    /// Display label of the selected option (its text, not
    /// its submission value).
    #[must_use]
    pub fn selected_label(&self, dom: &Dom, node_id: NodeId) -> String {
        let value = self.selected_value(dom, node_id);
        spiral_gyre::select_options(dom, node_id)
            .into_iter()
            .find(|(option_value, _)| *option_value == value)
            .map(|(_, label)| label)
            .unwrap_or(value)
    }
}
