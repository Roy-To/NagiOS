//! What an assistive service reads: shared metadata in the drawn order.

use nagi_ui::interaction::ComponentKind;
use nagi_ui::text::MessageKey;
use nagi_ui::{role_for_component, AccessibleNode, AccessibleState, KeyboardOperation};

use super::{category_list_node, category_nodes, field_node, list_row};
use crate::screen::{SearchFrame, SearchPhase};

/// Shared metadata plus the text that is not a catalog message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScreenItem {
    pub node: AccessibleNode,
    /// Localized words with what the message of the node cannot say, such as
    /// the title of a result or the name of an app.
    pub text: Option<String>,
}

pub(super) fn plain_node(kind: ComponentKind, name: &'static str) -> AccessibleNode {
    AccessibleNode {
        role: role_for_component(kind),
        name: MessageKey::new(name),
        description: None,
        state: AccessibleState::new(),
        focusable: false,
        keyboard: KeyboardOperation::None,
    }
}

/// The text field, status, categories, provider problems, results, and the
/// close shortcut. Up and Down select a result while the field or the strip keeps the
/// focus, so a result is selected but never focused. Every received result of
/// the chosen category is listed, also where the image has no room for it.
pub fn search_items(frame: &SearchFrame) -> Vec<ScreenItem> {
    let item = |node, text: &str| ScreenItem {
        node,
        text: Some(text.to_owned()),
    };
    let kind = match frame.phase {
        _ if frame.refused => ComponentKind::ErrorState,
        SearchPhase::Loading => ComponentKind::ProgressIndicator,
        SearchPhase::Failed => ComponentKind::ErrorState,
        SearchPhase::Ready if frame.rows.is_empty() => ComponentKind::EmptyState,
        SearchPhase::Idle | SearchPhase::Ready => ComponentKind::StatusBadge,
    };
    let mut status = plain_node(kind, frame.status_key);
    status.state.busy = frame.phase == SearchPhase::Loading;
    let mut items = vec![
        item(field_node(frame), &frame.query),
        item(status, &frame.status),
    ];

    items.extend(category_list_node(frame).map(|node| ScreenItem { node, text: None }));
    let tabs = category_nodes(frame).into_iter().zip(&frame.categories);
    items.extend(tabs.map(|(node, tab)| item(node, &tab.label)));

    for issue in &frame.issues {
        let node = plain_node(ComponentKind::ErrorState, issue.message_key);
        items.push(item(node, &issue.text));
    }

    if !frame.rows.is_empty() {
        items.push(ScreenItem {
            node: plain_node(ComponentKind::List, "search.result_count"),
            text: None,
        });
    }
    for row in &frame.rows {
        let mut node = plain_node(ComponentKind::ListItem, row.category.localization_key());
        node.keyboard = KeyboardOperation::NavigateAndActivate;
        node.state.disabled = !row.can_open;
        node.state.selected = row.selected;
        let drawn = list_row(row);
        items.push(item(node, &format!("{}: {}", drawn.title, drawn.detail)));
    }
    // Escape closes Search from either the field or the categories.
    items.push(ScreenItem {
        node: plain_node(ComponentKind::ShortcutHint, "search.key_close"),
        text: None,
    });
    items
}
