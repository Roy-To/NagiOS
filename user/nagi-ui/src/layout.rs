//! Logical-pixel layout, surface, and passive content contracts.

use crate::interaction::FeedbackState;
use crate::text::MessageKey;
use crate::tokens::{spacing, ColorRole, CornerRadius, ElevationRole, SpacingRole};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogicalSize {
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Insets {
    pub top: u8,
    pub right: u8,
    pub bottom: u8,
    pub left: u8,
}

impl Insets {
    pub const fn all(value: SpacingRole) -> Self {
        let value = spacing(value);
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    pub const fn symmetric(vertical: SpacingRole, horizontal: SpacingRole) -> Self {
        Self {
            top: spacing(vertical),
            right: spacing(horizontal),
            bottom: spacing(vertical),
            left: spacing(horizontal),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextAlignment {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutKind {
    Row {
        gap: SpacingRole,
        wrap: bool,
    },
    Column {
        gap: SpacingRole,
    },
    Stack {
        alignment: TextAlignment,
    },
    Grid {
        columns: u8,
        column_gap: SpacingRole,
        row_gap: SpacingRole,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutSpec {
    pub kind: LayoutKind,
    pub padding: Insets,
}

impl LayoutSpec {
    pub const fn new(kind: LayoutKind, padding: Insets) -> Self {
        Self { kind, padding }
    }

    pub const fn validate(self) -> Result<Self, LayoutError> {
        match self.kind {
            LayoutKind::Grid { columns: 0, .. } => Err(LayoutError::GridNeedsColumn),
            _ => Ok(self),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutError {
    GridNeedsColumn,
}

pub const fn layout_spec(kind: LayoutKind, padding: Insets) -> LayoutSpec {
    LayoutSpec::new(kind, padding)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceKind {
    WindowContent,
    Panel,
    Dialog,
    Sheet,
    Popover,
    SettingsPage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceFrame {
    pub background: ColorRole,
    pub border: ColorRole,
    pub elevation: ElevationRole,
    pub radius: CornerRadius,
    pub padding: Insets,
}

pub const fn surface_frame(kind: SurfaceKind) -> SurfaceFrame {
    match kind {
        SurfaceKind::WindowContent => SurfaceFrame {
            background: ColorRole::Surface,
            border: ColorRole::Border,
            elevation: ElevationRole::Raised,
            radius: CornerRadius::Medium,
            padding: Insets::all(SpacingRole::Large),
        },
        SurfaceKind::Panel => SurfaceFrame {
            background: ColorRole::Surface,
            border: ColorRole::Border,
            elevation: ElevationRole::Flat,
            radius: CornerRadius::Medium,
            padding: Insets::all(SpacingRole::Large),
        },
        SurfaceKind::Dialog => SurfaceFrame {
            background: ColorRole::SurfaceRaised,
            border: ColorRole::BorderStrong,
            elevation: ElevationRole::Overlay,
            radius: CornerRadius::Large,
            padding: Insets::all(SpacingRole::XLarge),
        },
        SurfaceKind::Sheet => SurfaceFrame {
            background: ColorRole::SurfaceRaised,
            border: ColorRole::Border,
            elevation: ElevationRole::Overlay,
            radius: CornerRadius::Large,
            padding: Insets::all(SpacingRole::Large),
        },
        SurfaceKind::Popover => SurfaceFrame {
            background: ColorRole::SurfaceRaised,
            border: ColorRole::BorderStrong,
            elevation: ElevationRole::Overlay,
            radius: CornerRadius::Medium,
            padding: Insets::all(SpacingRole::Small),
        },
        SurfaceKind::SettingsPage => SurfaceFrame {
            background: ColorRole::Canvas,
            border: ColorRole::Border,
            elevation: ElevationRole::Flat,
            radius: CornerRadius::Medium,
            padding: Insets::all(SpacingRole::XLarge),
        },
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
    Both,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScrollContract {
    pub axis: ScrollAxis,
    pub focusable: bool,
    pub line_step: SpacingRole,
    pub page_step: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SettingsRowSpec {
    pub label: MessageKey,
    pub description: Option<MessageKey>,
    pub control: SettingsControl,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsControl {
    None,
    Toggle,
    Picker,
    Navigation,
    Value,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EmptyStateSpec {
    pub title: MessageKey,
    pub description: MessageKey,
    pub action_label: Option<MessageKey>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ErrorStateSpec {
    pub title: MessageKey,
    pub description: MessageKey,
    pub action_label: Option<MessageKey>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShellRegionSpec {
    pub label: MessageKey,
}

impl ShellRegionSpec {
    pub const fn new(label: MessageKey) -> Self {
        Self { label }
    }
}

/// Shared first-party composition slots. The app supplies localized labels,
/// content, and behavior; the renderer decides how each region is presented.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ApplicationShellSpec {
    pub title: MessageKey,
    pub navigation: Option<ShellRegionSpec>,
    pub primary_content: ShellRegionSpec,
    pub sidebar: Option<ShellRegionSpec>,
    pub toolbar: Option<ShellRegionSpec>,
    pub status_area: Option<ShellRegionSpec>,
    pub overlay: Option<ShellRegionSpec>,
    pub dialog: Option<ShellRegionSpec>,
    pub content_state: FeedbackState,
}

impl ApplicationShellSpec {
    pub const fn new(title: MessageKey, primary_content: ShellRegionSpec) -> Self {
        Self {
            title,
            navigation: None,
            primary_content,
            sidebar: None,
            toolbar: None,
            status_area: None,
            overlay: None,
            dialog: None,
            content_state: FeedbackState::Ready,
        }
    }

    /// Includes required title/content regions and every configured optional slot.
    pub const fn visible_region_count(&self) -> u8 {
        2 + self.navigation.is_some() as u8
            + self.sidebar.is_some() as u8
            + self.toolbar.is_some() as u8
            + self.status_area.is_some() as u8
            + self.overlay.is_some() as u8
            + self.dialog.is_some() as u8
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TooltipTrigger {
    HoverOrFocus,
    FocusOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TooltipSpec {
    pub label: MessageKey,
    pub trigger: TooltipTrigger,
    pub show_delay_ms: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProgressState {
    Indeterminate,
    Determinate { value: u32, maximum: u32 },
}

impl ProgressState {
    pub const fn determinate(value: u32, maximum: u32) -> Option<Self> {
        if maximum == 0 || value > maximum {
            None
        } else {
            Some(Self::Determinate { value, maximum })
        }
    }
}

pub const fn progress_percent(progress: ProgressState) -> Option<u8> {
    match progress {
        ProgressState::Indeterminate => None,
        ProgressState::Determinate { value, maximum } => {
            if maximum == 0 || value > maximum {
                None
            } else {
                Some((((value as u64) * 100) / maximum as u64) as u8)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusTone {
    Neutral,
    Accent,
    Danger,
    Success,
    Warning,
}

pub const fn status_color_role(tone: StatusTone) -> ColorRole {
    match tone {
        StatusTone::Neutral => ColorRole::TextSecondary,
        StatusTone::Accent => ColorRole::Accent,
        StatusTone::Danger => ColorRole::Danger,
        StatusTone::Success => ColorRole::Success,
        StatusTone::Warning => ColorRole::Warning,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DividerOrientation {
    Horizontal,
    Vertical,
}

pub const fn divider_orientation(vertical: bool) -> DividerOrientation {
    if vertical {
        DividerOrientation::Vertical
    } else {
        DividerOrientation::Horizontal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_column_stack_and_grid_layout_contracts_are_explicit() {
        let padding = Insets::symmetric(SpacingRole::Medium, SpacingRole::Large);
        let layouts = [
            LayoutSpec::new(
                LayoutKind::Row {
                    gap: SpacingRole::Small,
                    wrap: true,
                },
                padding,
            ),
            LayoutSpec::new(
                LayoutKind::Column {
                    gap: SpacingRole::Medium,
                },
                padding,
            ),
            LayoutSpec::new(
                LayoutKind::Stack {
                    alignment: TextAlignment::Center,
                },
                padding,
            ),
            LayoutSpec::new(
                LayoutKind::Grid {
                    columns: 2,
                    column_gap: SpacingRole::Large,
                    row_gap: SpacingRole::Medium,
                },
                padding,
            ),
        ];
        assert!(layouts.iter().all(|layout| layout.validate().is_ok()));
        assert_eq!(padding.left, 16);
        assert_eq!(padding.top, 12);
        assert_eq!(
            LayoutSpec::new(
                LayoutKind::Grid {
                    columns: 0,
                    column_gap: SpacingRole::Zero,
                    row_gap: SpacingRole::Zero,
                },
                Insets::all(SpacingRole::Zero)
            )
            .validate(),
            Err(LayoutError::GridNeedsColumn)
        );
    }

    #[test]
    fn windows_dialogs_sheets_and_settings_share_surface_roles() {
        let dialog = surface_frame(SurfaceKind::Dialog);
        let popover = surface_frame(SurfaceKind::Popover);
        assert_eq!(dialog.elevation, ElevationRole::Overlay);
        assert_eq!(dialog.background, ColorRole::SurfaceRaised);
        assert!(dialog.padding.left > popover.padding.left);
        assert_eq!(
            surface_frame(SurfaceKind::SettingsPage).background,
            ColorRole::Canvas
        );
    }

    #[test]
    fn panel_and_popover_surface_frames_follow_the_shared_contract() {
        let panel = surface_frame(SurfaceKind::Panel);
        assert_eq!(panel.background, ColorRole::Surface);
        assert_eq!(panel.border, ColorRole::Border);
        assert_eq!(panel.elevation, ElevationRole::Flat);
        assert_eq!(panel.radius, CornerRadius::Medium);
        assert_eq!(panel.padding, Insets::all(SpacingRole::Large));
        assert_eq!(panel.padding.left, spacing(SpacingRole::Large));

        let popover = surface_frame(SurfaceKind::Popover);
        assert_eq!(popover.background, ColorRole::SurfaceRaised);
        assert_eq!(popover.border, ColorRole::BorderStrong);
        assert_eq!(popover.elevation, ElevationRole::Overlay);
        assert_eq!(popover.radius, CornerRadius::Medium);
        assert_eq!(popover.padding, Insets::all(SpacingRole::Small));
        assert_eq!(popover.padding.left, spacing(SpacingRole::Small));

        assert!(panel.padding.left > popover.padding.left);
    }

    #[test]
    fn progress_and_status_semantics_are_bounded() {
        let progress = ProgressState::determinate(3, 4).unwrap();
        assert_eq!(progress_percent(progress), Some(75));
        assert_eq!(ProgressState::determinate(1, 0), None);
        assert_eq!(ProgressState::determinate(5, 4), None);
        assert_eq!(progress_percent(ProgressState::Indeterminate), None);
        assert_eq!(status_color_role(StatusTone::Danger), ColorRole::Danger);
        assert_eq!(divider_orientation(false), DividerOrientation::Horizontal);
    }

    #[test]
    fn status_color_role_maps_every_tone_to_its_semantic_color() {
        assert_eq!(
            status_color_role(StatusTone::Neutral),
            ColorRole::TextSecondary
        );
        assert_eq!(status_color_role(StatusTone::Accent), ColorRole::Accent);
        assert_eq!(status_color_role(StatusTone::Danger), ColorRole::Danger);
        assert_eq!(status_color_role(StatusTone::Success), ColorRole::Success);
        assert_eq!(status_color_role(StatusTone::Warning), ColorRole::Warning);
    }

    #[test]
    fn progress_percent_rejects_over_limit_and_bounds_valid_values() {
        assert_eq!(progress_percent(ProgressState::Indeterminate), None);
        assert_eq!(
            progress_percent(ProgressState::Determinate {
                value: 1,
                maximum: 0
            }),
            None
        );
        assert_eq!(
            progress_percent(ProgressState::Determinate {
                value: 5,
                maximum: 4
            }),
            None
        );
        assert_eq!(
            progress_percent(ProgressState::Determinate {
                value: 0,
                maximum: 4
            }),
            Some(0)
        );
        assert_eq!(
            progress_percent(ProgressState::Determinate {
                value: 2,
                maximum: 4
            }),
            Some(50)
        );
        assert_eq!(
            progress_percent(ProgressState::Determinate {
                value: 4,
                maximum: 4
            }),
            Some(100)
        );
    }

    #[test]
    fn progress_percent_handles_u32_max_bounds_without_overflow() {
        let full = ProgressState::determinate(u32::MAX, u32::MAX).unwrap();
        assert_eq!(progress_percent(full), Some(100));

        let half = ProgressState::determinate((u32::MAX - 1) / 2, u32::MAX - 1).unwrap();
        assert_eq!(progress_percent(half), Some(50));
    }

    #[test]
    fn application_shell_requires_title_and_content_and_names_optional_regions() {
        let mut shell = ApplicationShellSpec::new(
            MessageKey::new("files.title"),
            ShellRegionSpec::new(MessageKey::new("files.content")),
        );
        assert_eq!(shell.visible_region_count(), 2);
        assert_eq!(shell.content_state, FeedbackState::Ready);
        shell.navigation = Some(ShellRegionSpec::new(MessageKey::new("files.navigation")));
        shell.sidebar = Some(ShellRegionSpec::new(MessageKey::new("files.locations")));
        shell.toolbar = Some(ShellRegionSpec::new(MessageKey::new("files.actions")));
        shell.status_area = Some(ShellRegionSpec::new(MessageKey::new("files.status")));
        shell.overlay = Some(ShellRegionSpec::new(MessageKey::new("files.overlay")));
        shell.dialog = Some(ShellRegionSpec::new(MessageKey::new("files.dialog")));

        assert_eq!(shell.title.as_str(), "files.title");
        assert_eq!(shell.primary_content.label.as_str(), "files.content");
        assert_eq!(shell.visible_region_count(), 8);
        assert_eq!(shell.dialog.unwrap().label.as_str(), "files.dialog");
    }

    #[test]
    fn each_optional_shell_region_counts_once_and_keeps_its_label() {
        let base = ApplicationShellSpec::new(
            MessageKey::new("shell.title"),
            ShellRegionSpec::new(MessageKey::new("shell.content")),
        );
        assert_eq!(base.visible_region_count(), 2);

        let mut navigation = base;
        navigation.navigation = Some(ShellRegionSpec::new(MessageKey::new("shell.navigation")));
        assert_eq!(navigation.visible_region_count(), 3);
        assert_eq!(
            navigation.navigation.unwrap().label.as_str(),
            "shell.navigation"
        );

        let mut sidebar = base;
        sidebar.sidebar = Some(ShellRegionSpec::new(MessageKey::new("shell.sidebar")));
        assert_eq!(sidebar.visible_region_count(), 3);
        assert_eq!(sidebar.sidebar.unwrap().label.as_str(), "shell.sidebar");

        let mut toolbar = base;
        toolbar.toolbar = Some(ShellRegionSpec::new(MessageKey::new("shell.toolbar")));
        assert_eq!(toolbar.visible_region_count(), 3);
        assert_eq!(toolbar.toolbar.unwrap().label.as_str(), "shell.toolbar");

        let mut status_area = base;
        status_area.status_area = Some(ShellRegionSpec::new(MessageKey::new("shell.status")));
        assert_eq!(status_area.visible_region_count(), 3);
        assert_eq!(
            status_area.status_area.unwrap().label.as_str(),
            "shell.status"
        );

        let mut overlay = base;
        overlay.overlay = Some(ShellRegionSpec::new(MessageKey::new("shell.overlay")));
        assert_eq!(overlay.visible_region_count(), 3);
        assert_eq!(overlay.overlay.unwrap().label.as_str(), "shell.overlay");

        let mut dialog = base;
        dialog.dialog = Some(ShellRegionSpec::new(MessageKey::new("shell.dialog")));
        assert_eq!(dialog.visible_region_count(), 3);
        assert_eq!(dialog.dialog.unwrap().label.as_str(), "shell.dialog");
    }

    #[test]
    fn error_state_uses_stable_localization_keys() {
        let error = ErrorStateSpec {
            title: MessageKey::new("network.error.title"),
            description: MessageKey::new("network.error.description"),
            action_label: Some(MessageKey::new("common.retry")),
        };
        assert_eq!(error.description.as_str(), "network.error.description");
        assert_eq!(error.action_label.unwrap().as_str(), "common.retry");
    }

    #[test]
    fn symmetric_insets_apply_distinct_vertical_and_horizontal_roles() {
        let mixed = Insets::symmetric(SpacingRole::Large, SpacingRole::Small);
        assert_eq!(mixed.top, spacing(SpacingRole::Large));
        assert_eq!(mixed.bottom, spacing(SpacingRole::Large));
        assert_eq!(mixed.left, spacing(SpacingRole::Small));
        assert_eq!(mixed.right, spacing(SpacingRole::Small));
        assert_ne!(mixed.top, mixed.left);

        let vertical_zero = Insets::symmetric(SpacingRole::Zero, SpacingRole::XLarge);
        assert_eq!(vertical_zero.top, 0);
        assert_eq!(vertical_zero.bottom, 0);
        assert_eq!(vertical_zero.left, spacing(SpacingRole::XLarge));
        assert_eq!(vertical_zero.right, spacing(SpacingRole::XLarge));

        let horizontal_zero = Insets::symmetric(SpacingRole::XLarge, SpacingRole::Zero);
        assert_eq!(horizontal_zero.top, spacing(SpacingRole::XLarge));
        assert_eq!(horizontal_zero.bottom, spacing(SpacingRole::XLarge));
        assert_eq!(horizontal_zero.left, 0);
        assert_eq!(horizontal_zero.right, 0);
    }
}
