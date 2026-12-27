//! Product rendering and input binding for the standalone Settings surface.
//!
//! The shared Settings session owns persistence, locale mirroring and the
//! fail-closed password handoff. This module owns only the display geometry
//! and the focus-visible state used by the Settings process.

use crate::settings_store::{
    panel::{SettingsAction, SettingsPanel, SettingsStatus},
    preferences::Preferences,
    runtime::{PreferencesPersistence, SettingsRuntime, SettingsSession},
};
use libnagi::{
    InputEvent, INPUT_EVENT_KEY, INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE,
    INPUT_KEY_SPACE, INPUT_KEY_TAB, INPUT_KEY_UP,
};
use nagi_localization::{text, Locale};
use nagi_ui::{ColorRole, ThemeMode, TypeRole};

pub(crate) const PRODUCT_SETTINGS_WIDTH: i32 = libnagi::SURFACE_WIDTH as i32;
pub(crate) const PRODUCT_SETTINGS_HEIGHT: i32 = libnagi::SURFACE_HEIGHT as i32;

const TITLE_TOP: i32 = 6;
const ROWS_TOP: i32 = 24;
const ROW_LEFT: i32 = 8;
const ROW_WIDTH: i32 = 304;
const ROW_HEIGHT: i32 = 18;
const ROW_STEP: i32 = 20;
const STATUS_TOP: i32 = 168;
const STATUS_LINE_HEIGHT: i32 = 10;
const INPUT_KEY_KEYPAD_ENTER: u16 = 96;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProductCanvasRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl ProductCanvasRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

pub(crate) trait ProductSettingsCanvas {
    fn fill_rect(&mut self, bounds: ProductCanvasRect, color: ColorRole);
    fn frame_rect(&mut self, bounds: ProductCanvasRect, color: ColorRole);
    fn text(
        &mut self,
        bounds: ProductCanvasRect,
        value: &str,
        typography: TypeRole,
        color: ColorRole,
    );
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProductSettingsInput {
    FocusNext,
    FocusPrevious,
    Activate,
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProductSettingsKeyInput {
    Ignored,
    Apply(ProductSettingsInput),
}

#[derive(Default)]
struct ProductSettingsKeyboard {
    shift: [bool; 2],
}

impl ProductSettingsKeyboard {
    fn handle_key(&mut self, code: u16, pressed: bool) -> ProductSettingsKeyInput {
        let shift = match code {
            42 => Some(0),
            54 => Some(1),
            _ => None,
        };
        if let Some(shift) = shift {
            self.shift[shift] = pressed;
            return ProductSettingsKeyInput::Ignored;
        }
        if !pressed {
            return ProductSettingsKeyInput::Ignored;
        }
        let input = match code {
            INPUT_KEY_TAB if self.shift.contains(&true) => ProductSettingsInput::FocusPrevious,
            INPUT_KEY_TAB | INPUT_KEY_DOWN => ProductSettingsInput::FocusNext,
            INPUT_KEY_UP => ProductSettingsInput::FocusPrevious,
            INPUT_KEY_ENTER | INPUT_KEY_KEYPAD_ENTER | INPUT_KEY_SPACE => {
                ProductSettingsInput::Activate
            }
            INPUT_KEY_ESCAPE => ProductSettingsInput::Cancel,
            _ => return ProductSettingsKeyInput::Ignored,
        };
        ProductSettingsKeyInput::Apply(input)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProductSettingsAction {
    Ignored,
    Redraw(Preferences),
    Close,
    PasswordChangeRequested,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProductSettingsNotice {
    PasswordChangeUnavailable,
}

impl ProductSettingsNotice {
    const fn label_key(self) -> &'static str {
        match self {
            Self::PasswordChangeUnavailable => "settings.password.unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Row {
    English,
    Japanese,
    Light,
    Dark,
    Password,
    Reload,
    Close,
}

const ROWS: [Row; 7] = [
    Row::English,
    Row::Japanese,
    Row::Light,
    Row::Dark,
    Row::Password,
    Row::Reload,
    Row::Close,
];

impl Row {
    const fn label_key(self) -> &'static str {
        match self {
            Self::English => "desktop.settings.option.en-US",
            Self::Japanese => "desktop.settings.option.ja-JP",
            Self::Light => "settings.theme.light",
            Self::Dark => "settings.theme.dark",
            Self::Password => "settings.password.title",
            Self::Reload => "settings.preferences.reload",
            Self::Close => "settings.preferences.close",
        }
    }

    fn selected(self, preferences: Preferences) -> bool {
        match self {
            Self::English => preferences.locale == Locale::EnUs,
            Self::Japanese => preferences.locale == Locale::JaJp,
            Self::Light => preferences.theme == ThemeMode::Light,
            Self::Dark => preferences.theme == ThemeMode::Dark,
            Self::Password | Self::Reload | Self::Close => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProductSettingsPresentation {
    preferences: Preferences,
    status: SettingsStatus,
    notice: Option<ProductSettingsNotice>,
    focus: usize,
}

impl ProductSettingsPresentation {
    pub(crate) const fn preferences(self) -> Preferences {
        self.preferences
    }

    pub(crate) const fn focus(self) -> usize {
        self.focus
    }
}

pub(crate) struct ProductSettings<'a, S: PreferencesPersistence> {
    session: SettingsSession<'a, S>,
    panel: SettingsPanel,
    notice: Option<ProductSettingsNotice>,
    focus: usize,
}

impl<'a, S: PreferencesPersistence> ProductSettings<'a, S> {
    pub(crate) fn open(runtime: SettingsRuntime<'a, S>) -> Self {
        let unavailable_locale = runtime.pre_login_locale;
        let session = crate::settings_store::open_session_with_unavailable_locale(
            runtime,
            unavailable_locale,
        );
        let panel = session.panel();
        Self {
            session,
            panel,
            notice: None,
            focus: 0,
        }
    }

    pub(crate) fn preferences(&self) -> Preferences {
        self.session.preferences()
    }

    pub(crate) fn presentation(&self) -> ProductSettingsPresentation {
        ProductSettingsPresentation {
            preferences: self.session.preferences(),
            status: self.session.status(),
            notice: self.notice,
            focus: self.focus,
        }
    }

    pub(crate) fn handle_input(&mut self, input: ProductSettingsInput) -> ProductSettingsAction {
        let dismissed_notice = self.notice.take().is_some();
        let code = match input {
            ProductSettingsInput::FocusNext => {
                self.focus = (self.focus + 1) % ROWS.len();
                INPUT_KEY_TAB
            }
            ProductSettingsInput::FocusPrevious => {
                self.focus = (self.focus + ROWS.len() - 1) % ROWS.len();
                INPUT_KEY_UP
            }
            ProductSettingsInput::Activate => INPUT_KEY_ENTER,
            ProductSettingsInput::Cancel => INPUT_KEY_ESCAPE,
        };
        let action = self.panel.on_key(InputEvent {
            event_type: INPUT_EVENT_KEY,
            code,
            value: 1,
        });
        let result = self.apply(action);
        if dismissed_notice && matches!(result, ProductSettingsAction::Ignored) {
            ProductSettingsAction::Redraw(self.preferences())
        } else {
            result
        }
    }

    pub(crate) fn handle_pointer_motion(&mut self, x: u16, y: u16) -> ProductSettingsAction {
        let action = self.panel.on_pointer_motion(x, y);
        if matches!(action, SettingsAction::Redraw) {
            self.notice = None;
        }
        if let Some(index) = row_at(x, y) {
            self.focus = index;
        }
        self.apply(action)
    }

    pub(crate) fn handle_pointer_button(&mut self, x: u16, y: u16) -> ProductSettingsAction {
        let Some(index) = row_at(x, y) else {
            return ProductSettingsAction::Ignored;
        };
        let dismissed_notice = self.notice.take().is_some();
        let previous_focus = self.focus;
        let action = self.panel.on_primary_pointer_button(x, y);
        self.focus = index;
        let result = self.apply(action);
        if matches!(result, ProductSettingsAction::Ignored)
            && (dismissed_notice || self.focus != previous_focus)
        {
            ProductSettingsAction::Redraw(self.preferences())
        } else {
            result
        }
    }

    #[cfg(any(
        test,
        all(
            unix,
            target_os = "linux",
            target_arch = "x86_64",
            feature = "m10-desktop"
        )
    ))]
    fn handle_surface_input(
        &mut self,
        keyboard: &mut ProductSettingsKeyboard,
        kind: nagi_desktop_surface_contract::SurfaceInputKind,
    ) -> ProductSettingsAction {
        use nagi_desktop_surface_contract::SurfaceInputKind;

        match kind {
            SurfaceInputKind::Key { code, pressed } => match keyboard.handle_key(code, pressed) {
                ProductSettingsKeyInput::Ignored => ProductSettingsAction::Ignored,
                ProductSettingsKeyInput::Apply(input) => self.handle_input(input),
            },
            SurfaceInputKind::PointerMotion { x, y } => self.handle_pointer_motion(x, y),
            SurfaceInputKind::PointerButton {
                // The release Desktop sends its normalized button number.
                button: 1,
                pressed: true,
                x,
                y,
            } => self.handle_pointer_button(x, y),
            _ => ProductSettingsAction::Ignored,
        }
    }

    pub(crate) fn show_password_change_unavailable(&mut self) {
        self.notice = Some(ProductSettingsNotice::PasswordChangeUnavailable);
    }

    fn apply(&mut self, action: SettingsAction) -> ProductSettingsAction {
        match action {
            SettingsAction::Ignored => ProductSettingsAction::Ignored,
            SettingsAction::Redraw => ProductSettingsAction::Redraw(self.preferences()),
            SettingsAction::Close => ProductSettingsAction::Close,
            SettingsAction::ChangePassword => ProductSettingsAction::PasswordChangeRequested,
            action @ (SettingsAction::Save(_)
            | SettingsAction::SaveProfileChoice(_)
            | SettingsAction::Reload) => {
                self.session.update(action, &mut self.panel);
                ProductSettingsAction::Redraw(self.preferences())
            }
        }
    }
}

pub(crate) fn draw_product_settings(
    canvas: &mut impl ProductSettingsCanvas,
    presentation: ProductSettingsPresentation,
) {
    canvas.fill_rect(
        ProductCanvasRect::new(0, 0, PRODUCT_SETTINGS_WIDTH, PRODUCT_SETTINGS_HEIGHT),
        ColorRole::Canvas,
    );
    canvas.fill_rect(
        ProductCanvasRect::new(0, 0, PRODUCT_SETTINGS_WIDTH, 20),
        ColorRole::SurfaceSunken,
    );
    let title = fit_one_line(
        text(presentation.preferences.locale, "settings.app.title"),
        PRODUCT_SETTINGS_WIDTH - 16,
    );
    canvas.text(
        ProductCanvasRect::new(8, TITLE_TOP, PRODUCT_SETTINGS_WIDTH - 16, 10),
        &title,
        TypeRole::Title,
        ColorRole::TextPrimary,
    );

    let selected_label = text(
        presentation.preferences.locale,
        "desktop.settings.option.selected",
    );
    for (index, row) in ROWS.into_iter().enumerate() {
        let row_bounds = ProductCanvasRect::new(
            ROW_LEFT,
            ROWS_TOP + index as i32 * ROW_STEP,
            ROW_WIDTH,
            ROW_HEIGHT,
        );
        let selected = row.selected(presentation.preferences);
        canvas.fill_rect(
            row_bounds,
            if selected {
                ColorRole::Selection
            } else {
                ColorRole::Surface
            },
        );
        if index == presentation.focus {
            canvas.frame_rect(row_bounds, ColorRole::Focus);
        }

        let label = text(presentation.preferences.locale, row.label_key());
        let selected_width = if selected {
            display_width(selected_label) + 8
        } else {
            0
        };
        let available_label_width = (row_bounds.width - 17 - selected_width).max(0);
        let fitted_label = fit_one_line(label, available_label_width);
        canvas.text(
            ProductCanvasRect::new(
                row_bounds.x + 6,
                row_bounds.y + 4,
                available_label_width,
                row_bounds.height - 8,
            ),
            &fitted_label,
            TypeRole::Label,
            ColorRole::TextPrimary,
        );
        if selected {
            let marker = ProductCanvasRect::new(
                row_bounds.x + row_bounds.width - display_width(selected_label) - 5,
                row_bounds.y + 5,
                display_width(selected_label),
                row_bounds.height - 8,
            );
            canvas.text(
                marker,
                selected_label,
                TypeRole::Caption,
                ColorRole::TextSecondary,
            );
        }
    }

    let status_key = presentation
        .notice
        .map(ProductSettingsNotice::label_key)
        .or_else(|| status_key(presentation.status));
    let Some(status_key) = status_key else {
        return;
    };
    let status = text(presentation.preferences.locale, status_key);
    let available_width = (PRODUCT_SETTINGS_WIDTH - 16).min(display_width(status));
    let lines = wrap_text(status, available_width.max(1));
    let available_lines =
        ((PRODUCT_SETTINGS_HEIGHT - STATUS_TOP) / STATUS_LINE_HEIGHT).max(0) as usize;
    for (index, line) in lines.into_iter().take(available_lines).enumerate() {
        let line_bounds = ProductCanvasRect::new(
            8,
            STATUS_TOP + index as i32 * STATUS_LINE_HEIGHT,
            PRODUCT_SETTINGS_WIDTH - 16,
            STATUS_LINE_HEIGHT,
        );
        canvas.text(line_bounds, &line, TypeRole::Caption, ColorRole::Danger);
    }
}

const fn status_key(status: SettingsStatus) -> Option<&'static str> {
    match status {
        SettingsStatus::Idle => None,
        SettingsStatus::SaveFailed => Some("settings.preferences.save-failed"),
        SettingsStatus::ReloadRequired => Some("settings.preferences.reload-required"),
        SettingsStatus::LocaleSyncFailed => Some("settings.preferences.locale-sync-failed"),
    }
}

fn row_at(x: u16, y: u16) -> Option<usize> {
    const LEFT: u16 = ROW_LEFT as u16;
    const RIGHT: u16 = (ROW_LEFT + ROW_WIDTH) as u16;
    const TOP: u16 = ROWS_TOP as u16;
    const HEIGHT: u16 = ROW_HEIGHT as u16;
    const STEP: u16 = ROW_STEP as u16;

    if !(LEFT..RIGHT).contains(&x) || y < TOP {
        return None;
    }
    let offset = y - TOP;
    let index = usize::from(offset / STEP);
    if index >= ROWS.len() || offset % STEP >= HEIGHT {
        None
    } else {
        Some(index)
    }
}

fn display_width(value: &str) -> i32 {
    value.chars().map(character_width).sum()
}

fn fit_one_line(value: &str, maximum: i32) -> String {
    if maximum <= 0 {
        return String::new();
    }
    if display_width(value) <= maximum {
        return value.to_owned();
    }
    let ellipsis = "...";
    let budget = (maximum - display_width(ellipsis)).max(0);
    let mut fitted = String::new();
    let mut width = 0;
    for character in value.chars() {
        let next = character_width(character);
        if width + next > budget {
            break;
        }
        fitted.push(character);
        width += next;
    }
    fitted.push_str(ellipsis);
    fitted
}

fn wrap_text(value: &str, maximum: i32) -> Vec<String> {
    let maximum = maximum.max(1);
    let mut lines = Vec::new();
    let mut start = 0;
    let mut width = 0;
    let mut last_space_end = None;
    for (index, character) in value.char_indices() {
        let next = character_width(character);
        if width > 0 && width + next > maximum {
            let end = last_space_end.unwrap_or(index);
            lines.push(value[start..end].to_owned());
            start = end;
            width = value[start..index].chars().map(character_width).sum();
            last_space_end = None;
        }
        width += next;
        if character.is_whitespace() {
            last_space_end = Some(index + character.len_utf8());
        }
    }
    if start < value.len() {
        lines.push(value[start..].to_owned());
    }
    lines
}

// The standalone Settings surface uses the shared bitmap painter's fixed
// cell metrics. Keeping these values local avoids pulling Nagi-target font
// symbols into the host-only layout tests.
const fn character_width(character: char) -> i32 {
    if character.is_ascii() {
        7
    } else {
        10
    }
}

#[cfg(all(
    unix,
    target_os = "linux",
    target_arch = "x86_64",
    feature = "m10-desktop"
))]
mod client {
    use std::os::unix::net::UnixStream;

    use nagi_desktop_surface_contract::{SurfaceClient, SurfaceClientError, SurfaceError};
    use nagi_ui::{color, ColorRole, TypeRole};

    use super::{
        draw_product_settings, ProductCanvasRect, ProductSettings, ProductSettingsAction,
        ProductSettingsCanvas, ProductSettingsKeyboard, PRODUCT_SETTINGS_HEIGHT,
        PRODUCT_SETTINGS_WIDTH,
    };
    use crate::{settings_store::runtime::PreferencesPersistence, ui::Painter};

    const RGBA8_BYTES: usize =
        PRODUCT_SETTINGS_WIDTH as usize * PRODUCT_SETTINGS_HEIGHT as usize * 4;

    pub(crate) type ProductSettingsClientError = SurfaceClientError;

    // Painter borrows the same fixed surface it paints. This adapter keeps the
    // surface vector and the renderer's semantic role mapping in one place.
    struct PixelSettingsCanvas<'a> {
        pixels: &'a mut [u32],
        theme: nagi_ui::ThemeMode,
    }

    impl ProductSettingsCanvas for PixelSettingsCanvas<'_> {
        fn fill_rect(&mut self, bounds: ProductCanvasRect, color_role: ColorRole) {
            let mut painter = Painter::new(self.pixels);
            painter.fill(
                crate::ui::Rect::new(bounds.x, bounds.y, bounds.width, bounds.height),
                color(self.theme, color_role).to_pixel(),
            );
        }

        fn frame_rect(&mut self, bounds: ProductCanvasRect, color_role: ColorRole) {
            let mut painter = Painter::new(self.pixels);
            painter.frame(
                crate::ui::Rect::new(bounds.x, bounds.y, bounds.width, bounds.height),
                color(self.theme, color_role).to_pixel(),
            );
        }

        fn text(
            &mut self,
            bounds: ProductCanvasRect,
            value: &str,
            _typography: TypeRole,
            color_role: ColorRole,
        ) {
            let mut painter = Painter::new(self.pixels);
            painter.text(
                bounds.x,
                bounds.y,
                value.as_bytes(),
                color(self.theme, color_role).to_pixel(),
            );
        }
    }

    pub(crate) struct ProductSettingsClient<'a, P: PreferencesPersistence> {
        settings: ProductSettings<'a, P>,
        client: SurfaceClient<UnixStream>,
        frame: Vec<u8>,
        keyboard: ProductSettingsKeyboard,
    }

    impl<'a, P: PreferencesPersistence> ProductSettingsClient<'a, P> {
        pub(crate) fn connect_from_inherited(
            runtime: crate::settings_store::runtime::SettingsRuntime<'a, P>,
            stream: UnixStream,
            app_identifier: &[u8],
        ) -> Result<Self, ProductSettingsClientError> {
            let (client, ready) = SurfaceClient::from_inherited_stream(stream, app_identifier)?;
            if ready.max_width < PRODUCT_SETTINGS_WIDTH as u16
                || ready.max_height < PRODUCT_SETTINGS_HEIGHT as u16
            {
                return Err(SurfaceClientError::Contract(SurfaceError::InvalidFrameSize));
            }
            Ok(Self {
                settings: ProductSettings::open(runtime),
                client,
                frame: vec![0; RGBA8_BYTES],
                keyboard: ProductSettingsKeyboard::default(),
            })
        }

        pub(crate) fn present_frame(&mut self) -> Result<u64, ProductSettingsClientError> {
            self.copy_rgba8_frame();
            self.client.present_frame(
                PRODUCT_SETTINGS_WIDTH as u16,
                PRODUCT_SETTINGS_HEIGHT as u16,
                &self.frame,
            )
        }

        pub(crate) fn show_password_change_unavailable(&mut self) {
            self.settings.show_password_change_unavailable();
        }

        pub(crate) fn receive_input(
            &mut self,
        ) -> Result<Option<ProductSettingsAction>, ProductSettingsClientError> {
            let Some(event) = self.client.receive_input_event()? else {
                return Ok(None);
            };
            Ok(Some(
                self.settings
                    .handle_surface_input(&mut self.keyboard, event.kind),
            ))
        }

        fn copy_rgba8_frame(&mut self) {
            let mut pixels =
                vec![0_u32; PRODUCT_SETTINGS_WIDTH as usize * PRODUCT_SETTINGS_HEIGHT as usize];
            let presentation = self.settings.presentation();
            let mut canvas = PixelSettingsCanvas {
                pixels: &mut pixels,
                theme: presentation.preferences().theme,
            };
            draw_product_settings(&mut canvas, presentation);
            for (pixel, rgba) in pixels
                .into_iter()
                .zip(self.frame.chunks_exact_mut(core::mem::size_of::<u32>()))
            {
                rgba.copy_from_slice(&pixel.to_le_bytes());
            }
        }
    }
}

#[cfg(all(
    unix,
    target_os = "linux",
    target_arch = "x86_64",
    feature = "m10-desktop"
))]
pub(crate) use client::ProductSettingsClient;

#[cfg(test)]
mod tests;
