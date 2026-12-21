//! Accessibility metadata contract for renderer and input adapters.

use crate::interaction::ComponentKind;
use crate::text::MessageKey;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessibleRole {
    Button,
    TextField,
    SearchBox,
    ComboBox,
    Checkbox,
    RadioButton,
    Switch,
    List,
    ListItem,
    Navigation,
    Toolbar,
    Tab,
    TabList,
    Menu,
    MenuItem,
    Dialog,
    Group,
    ProgressIndicator,
    Status,
    Alert,
    Tooltip,
    Separator,
    ScrollArea,
    CommandPalette,
    Command,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckedState {
    NotApplicable,
    Unchecked,
    Checked,
    Mixed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessibleState {
    pub disabled: bool,
    pub selected: bool,
    pub checked: CheckedState,
    pub expanded: Option<bool>,
    pub busy: bool,
    pub invalid: bool,
    pub focused: bool,
}

impl AccessibleState {
    pub const fn new() -> Self {
        Self {
            disabled: false,
            selected: false,
            checked: CheckedState::NotApplicable,
            expanded: None,
            busy: false,
            invalid: false,
            focused: false,
        }
    }
}

impl Default for AccessibleState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyboardOperation {
    None,
    ActivateEnterOrSpace,
    EditText,
    NavigateAndActivate,
    RovingFocus,
    DialogDefaultCancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessibleNode {
    pub role: AccessibleRole,
    pub name: MessageKey,
    pub description: Option<MessageKey>,
    pub state: AccessibleState,
    pub focusable: bool,
    pub keyboard: KeyboardOperation,
}

/// Associates a validated input node with the stable message key it exposes
/// when invalid. The renderer decides how to announce or display the error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessibleField {
    pub control: AccessibleNode,
    pub error_message: Option<MessageKey>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessibleFieldError {
    NotAnInput,
    InvalidStateNeedsMessage,
    ValidStateHasErrorMessage,
}

impl AccessibleField {
    pub const fn new(
        control: AccessibleNode,
        error_message: Option<MessageKey>,
    ) -> Result<Self, AccessibleFieldError> {
        let is_input = matches!(
            control.role,
            AccessibleRole::TextField
                | AccessibleRole::SearchBox
                | AccessibleRole::ComboBox
                | AccessibleRole::Checkbox
                | AccessibleRole::RadioButton
                | AccessibleRole::Switch
        );
        if !is_input {
            return Err(AccessibleFieldError::NotAnInput);
        }
        match (control.state.invalid, error_message) {
            (true, None) => Err(AccessibleFieldError::InvalidStateNeedsMessage),
            (false, Some(_)) => Err(AccessibleFieldError::ValidStateHasErrorMessage),
            _ => Ok(Self {
                control,
                error_message,
            }),
        }
    }
}

pub const fn role_for_component(kind: ComponentKind) -> AccessibleRole {
    match kind {
        ComponentKind::Button | ComponentKind::IconButton => AccessibleRole::Button,
        ComponentKind::TextField => AccessibleRole::TextField,
        ComponentKind::SearchField => AccessibleRole::SearchBox,
        ComponentKind::Select => AccessibleRole::ComboBox,
        ComponentKind::Checkbox => AccessibleRole::Checkbox,
        ComponentKind::Radio => AccessibleRole::RadioButton,
        ComponentKind::Switch => AccessibleRole::Switch,
        ComponentKind::List => AccessibleRole::List,
        ComponentKind::ListItem => AccessibleRole::ListItem,
        ComponentKind::Sidebar => AccessibleRole::Navigation,
        ComponentKind::Toolbar => AccessibleRole::Toolbar,
        ComponentKind::TabSegment => AccessibleRole::Tab,
        ComponentKind::Tabs => AccessibleRole::TabList,
        ComponentKind::Menu | ComponentKind::ContextMenu => AccessibleRole::Menu,
        ComponentKind::MenuItem => AccessibleRole::MenuItem,
        ComponentKind::Dialog | ComponentKind::Sheet | ComponentKind::Popover => {
            AccessibleRole::Dialog
        }
        ComponentKind::WindowContentFrame
        | ComponentKind::SettingsRow
        | ComponentKind::SettingsPage
        | ComponentKind::SectionHeader => AccessibleRole::Group,
        ComponentKind::ProgressIndicator => AccessibleRole::ProgressIndicator,
        ComponentKind::EmptyState | ComponentKind::StatusBadge => AccessibleRole::Status,
        ComponentKind::ErrorState => AccessibleRole::Alert,
        ComponentKind::Tooltip => AccessibleRole::Tooltip,
        ComponentKind::Divider => AccessibleRole::Separator,
        ComponentKind::ScrollContainer => AccessibleRole::ScrollArea,
        ComponentKind::CommandPalette => AccessibleRole::CommandPalette,
        ComponentKind::Panel | ComponentKind::ApplicationShell => AccessibleRole::Group,
        ComponentKind::CommandResultRow | ComponentKind::ShortcutHint => AccessibleRole::Command,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessibility_metadata_keeps_role_name_state_and_keyboard_contract() {
        let mut state = AccessibleState::new();
        state.checked = CheckedState::Checked;
        state.focused = true;
        let node = AccessibleNode {
            role: role_for_component(ComponentKind::Switch),
            name: MessageKey::new("settings.wifi.enabled"),
            description: Some(MessageKey::new("settings.wifi.description")),
            state,
            focusable: true,
            keyboard: KeyboardOperation::ActivateEnterOrSpace,
        };
        assert_eq!(node.role, AccessibleRole::Switch);
        assert_eq!(node.state.checked, CheckedState::Checked);
        assert!(node.focusable);
        assert_eq!(node.keyboard, KeyboardOperation::ActivateEnterOrSpace);
    }

    #[test]
    fn command_palette_and_settings_components_have_semantic_roles() {
        assert_eq!(
            role_for_component(ComponentKind::CommandPalette),
            AccessibleRole::CommandPalette
        );
        assert_eq!(
            role_for_component(ComponentKind::SettingsRow),
            AccessibleRole::Group
        );
        assert_eq!(
            role_for_component(ComponentKind::MenuItem),
            AccessibleRole::MenuItem
        );
        assert_eq!(
            role_for_component(ComponentKind::Select),
            AccessibleRole::ComboBox
        );
        assert_eq!(
            role_for_component(ComponentKind::Tabs),
            AccessibleRole::TabList
        );
        assert_eq!(
            role_for_component(ComponentKind::ErrorState),
            AccessibleRole::Alert
        );
    }

    #[test]
    fn invalid_inputs_require_an_associated_error_message_key() {
        let mut state = AccessibleState::new();
        state.invalid = true;
        let control = AccessibleNode {
            role: AccessibleRole::TextField,
            name: MessageKey::new("account.email"),
            description: None,
            state,
            focusable: true,
            keyboard: KeyboardOperation::EditText,
        };
        let relation =
            AccessibleField::new(control, Some(MessageKey::new("account.email.invalid"))).unwrap();
        assert_eq!(relation.control.name.as_str(), "account.email");
        assert_eq!(
            relation.error_message.unwrap().as_str(),
            "account.email.invalid"
        );
        assert_eq!(
            AccessibleField::new(control, None),
            Err(AccessibleFieldError::InvalidStateNeedsMessage)
        );
    }

    #[test]
    fn error_relations_reject_non_inputs_and_errors_on_valid_fields() {
        let valid = AccessibleNode {
            role: AccessibleRole::TextField,
            name: MessageKey::new("search.query"),
            description: None,
            state: AccessibleState::new(),
            focusable: true,
            keyboard: KeyboardOperation::EditText,
        };
        assert_eq!(
            AccessibleField::new(valid, Some(MessageKey::new("search.error"))),
            Err(AccessibleFieldError::ValidStateHasErrorMessage)
        );
        let button = AccessibleNode {
            role: AccessibleRole::Button,
            ..valid
        };
        assert_eq!(
            AccessibleField::new(button, None),
            Err(AccessibleFieldError::NotAnInput)
        );
    }

    #[test]
    fn search_box_and_combo_box_error_relations_follow_the_field_contract() {
        let cases = [
            (
                AccessibleRole::SearchBox,
                "search.query",
                "search.query.invalid",
            ),
            (AccessibleRole::ComboBox, "view.sort", "view.sort.invalid"),
        ];

        for (role, name_key, error_key_text) in cases {
            let error_key = MessageKey::new(error_key_text);

            let valid_control = AccessibleNode {
                role,
                name: MessageKey::new(name_key),
                description: None,
                state: AccessibleState::new(),
                focusable: true,
                keyboard: KeyboardOperation::EditText,
            };

            // valid + no error succeeds
            let valid = AccessibleField::new(valid_control, None).unwrap();
            assert_eq!(valid.control.role, role);
            assert_eq!(valid.error_message, None);

            // invalid + error key succeeds and preserves the stable message key
            let mut invalid_state = AccessibleState::new();
            invalid_state.invalid = true;
            let invalid_control = AccessibleNode {
                state: invalid_state,
                ..valid_control
            };
            let invalid = AccessibleField::new(invalid_control, Some(error_key)).unwrap();
            assert_eq!(invalid.error_message, Some(error_key));
            assert_eq!(invalid.error_message.unwrap().as_str(), error_key_text);

            // invalid + no error is rejected
            assert_eq!(
                AccessibleField::new(invalid_control, None),
                Err(AccessibleFieldError::InvalidStateNeedsMessage)
            );

            // valid + error key is rejected
            assert_eq!(
                AccessibleField::new(valid_control, Some(error_key)),
                Err(AccessibleFieldError::ValidStateHasErrorMessage)
            );
        }
    }

    #[test]
    fn toggle_roles_and_checked_state_follow_the_field_contract() {
        let cases = [
            (
                ComponentKind::Checkbox,
                AccessibleRole::Checkbox,
                "settings.notifications.enabled",
                "settings.notifications.invalid",
                CheckedState::Unchecked,
            ),
            (
                ComponentKind::Radio,
                AccessibleRole::RadioButton,
                "settings.theme.dark",
                "settings.theme.invalid",
                CheckedState::Checked,
            ),
            (
                ComponentKind::Switch,
                AccessibleRole::Switch,
                "settings.wifi.enabled",
                "settings.wifi.invalid",
                CheckedState::Checked,
            ),
        ];

        for (kind, role, name_key, error_key_text, checked) in cases {
            assert_eq!(role_for_component(kind), role);

            let error_key = MessageKey::new(error_key_text);
            let valid_control = AccessibleNode {
                role,
                name: MessageKey::new(name_key),
                description: None,
                state: AccessibleState {
                    checked,
                    ..AccessibleState::new()
                },
                focusable: true,
                keyboard: KeyboardOperation::ActivateEnterOrSpace,
            };

            // valid + no error succeeds and preserves the checked state
            let valid = AccessibleField::new(valid_control, None).unwrap();
            assert_eq!(valid.control.role, role);
            assert_eq!(valid.control.state.checked, checked);
            assert_eq!(valid.error_message, None);

            // invalid + error key succeeds and preserves the key and checked state
            let mut invalid_state = valid_control.state;
            invalid_state.invalid = true;
            let invalid_control = AccessibleNode {
                state: invalid_state,
                ..valid_control
            };
            let invalid = AccessibleField::new(invalid_control, Some(error_key)).unwrap();
            assert_eq!(invalid.control.state.checked, checked);
            assert_eq!(invalid.error_message, Some(error_key));
            assert_eq!(invalid.error_message.unwrap().as_str(), error_key_text);

            // invalid + no error is rejected
            assert_eq!(
                AccessibleField::new(invalid_control, None),
                Err(AccessibleFieldError::InvalidStateNeedsMessage)
            );
        }
    }

    #[test]
    fn surfaces_status_and_error_components_have_semantic_roles() {
        let cases = [
            (ComponentKind::Dialog, AccessibleRole::Dialog),
            (ComponentKind::Sheet, AccessibleRole::Dialog),
            (ComponentKind::Popover, AccessibleRole::Dialog),
            (
                ComponentKind::ProgressIndicator,
                AccessibleRole::ProgressIndicator,
            ),
            (ComponentKind::StatusBadge, AccessibleRole::Status),
            (ComponentKind::ErrorState, AccessibleRole::Alert),
        ];

        for (kind, role) in cases {
            assert_eq!(role_for_component(kind), role);
        }
    }

    #[test]
    fn navigation_components_have_semantic_roles() {
        let cases = [
            (ComponentKind::Sidebar, AccessibleRole::Navigation),
            (ComponentKind::Toolbar, AccessibleRole::Toolbar),
            (ComponentKind::List, AccessibleRole::List),
            (ComponentKind::ListItem, AccessibleRole::ListItem),
            (ComponentKind::TabSegment, AccessibleRole::Tab),
        ];

        for (kind, role) in cases {
            assert_eq!(role_for_component(kind), role);
        }
    }
}
