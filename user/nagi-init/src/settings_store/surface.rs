//! Settings app adapter for the Desktop-owned copied-frame surface contract.
//!
//! The app renders into its own fixed logical surface and copies RGBA8 pixels
//! to the caller's buffer. The Desktop/C2 layer owns NIPC transport, the
//! surface lease, focus routing, and C1 Session/C3 process-generation binding.
//! The semantic input type below is app-local; it is not a wire or authority
//! type and must only be constructed from C2's already-authorized focused
//! surface channel.

use super::{
    panel::{SettingsAction, SettingsPanel},
    preferences::Preferences,
    runtime::{PreferencesPersistence, SettingsRuntime, SettingsSession},
};
use crate::ui::Painter;
use libnagi::{
    InputEvent, INPUT_EVENT_KEY, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP,
    SURFACE_HEIGHT, SURFACE_WIDTH,
};

pub(crate) const SETTINGS_SURFACE_WIDTH: usize = SURFACE_WIDTH as usize;
pub(crate) const SETTINGS_SURFACE_HEIGHT: usize = SURFACE_HEIGHT as usize;
pub(crate) const SETTINGS_SURFACE_RGBA8_BYTES: usize =
    SETTINGS_SURFACE_WIDTH * SETTINGS_SURFACE_HEIGHT * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSurfaceInput {
    FocusNext,
    FocusPrevious,
    Activate,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSurfaceAction {
    Ignored,
    Redraw(Preferences),
    Close,
    PasswordChangeRequested,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceRenderError {
    WrongBufferLength { expected: usize, actual: usize },
}

pub(crate) struct SettingsSurface<'a, S: PreferencesPersistence> {
    session: SettingsSession<'a, S>,
    panel: SettingsPanel,
}

impl<'a, S: PreferencesPersistence> SettingsSurface<'a, S> {
    pub(crate) fn open(runtime: SettingsRuntime<'a, S>) -> Self {
        let session = SettingsSession::open(runtime);
        let panel = session.panel();
        Self { session, panel }
    }

    pub(crate) fn preferences(&self) -> Preferences {
        self.session.preferences()
    }

    /// Accept a focus-routed semantic command from the Desktop surface owner.
    /// Password bytes and arbitrary key/text events cannot be represented by
    /// this app-facing type; a request to change credentials returns to C1.
    pub(crate) fn handle_focused_input(
        &mut self,
        input: SettingsSurfaceInput,
    ) -> SettingsSurfaceAction {
        let code = match input {
            SettingsSurfaceInput::FocusNext => INPUT_KEY_TAB,
            SettingsSurfaceInput::FocusPrevious => INPUT_KEY_UP,
            SettingsSurfaceInput::Activate => INPUT_KEY_ENTER,
            SettingsSurfaceInput::Cancel => INPUT_KEY_ESCAPE,
        };
        let event = InputEvent {
            event_type: INPUT_EVENT_KEY,
            code,
            value: 1,
        };
        match self.panel.on_key(event) {
            SettingsAction::Ignored => SettingsSurfaceAction::Ignored,
            SettingsAction::Redraw => SettingsSurfaceAction::Redraw(self.preferences()),
            SettingsAction::Close => SettingsSurfaceAction::Close,
            SettingsAction::ChangePassword => SettingsSurfaceAction::PasswordChangeRequested,
            action @ (SettingsAction::Save(_) | SettingsAction::Reload) => {
                self.session.update(action, &mut self.panel);
                SettingsSurfaceAction::Redraw(self.preferences())
            }
        }
    }

    /// Copy the app's current Settings image into a fixed-size RGBA8 buffer.
    /// The Desktop's shared surface contract wraps this copied frame in its
    /// bounded begin/chunk/commit NIPC sequence.
    pub(crate) fn copy_rgba8_frame(&self, output: &mut [u8]) -> Result<(), SurfaceRenderError> {
        if output.len() != SETTINGS_SURFACE_RGBA8_BYTES {
            return Err(SurfaceRenderError::WrongBufferLength {
                expected: SETTINGS_SURFACE_RGBA8_BYTES,
                actual: output.len(),
            });
        }

        let mut pixels = vec![0_u32; SETTINGS_SURFACE_WIDTH * SETTINGS_SURFACE_HEIGHT];
        self.panel.render(&mut Painter::new(&mut pixels));
        for (pixel, rgba) in pixels
            .into_iter()
            .zip(output.chunks_exact_mut(core::mem::size_of::<u32>()))
        {
            rgba.copy_from_slice(&pixel.to_le_bytes());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_store::{
        preferences::{PreferencesError, ReadPreferences},
        runtime::PasswordResult,
    };
    use nagi_localization::Locale;
    use nagi_persistence_contract::Revision;
    use nagi_ui::ThemeMode;
    use std::{cell::RefCell, rc::Rc};

    #[derive(Default)]
    struct Persisted {
        preferences: Option<Preferences>,
        writes: usize,
    }

    struct TestStore(Rc<RefCell<Persisted>>);

    impl PreferencesPersistence for TestStore {
        fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
            Ok(match self.0.borrow().preferences {
                Some(preferences) => ReadPreferences::Restored {
                    preferences,
                    invalid_locale: false,
                    invalid_theme: false,
                },
                None => ReadPreferences::Missing,
            })
        }

        fn save(&mut self, preferences: Preferences) -> Result<Revision, PreferencesError> {
            let mut persisted = self.0.borrow_mut();
            persisted.writes += 1;
            persisted.preferences = Some(preferences);
            Ok(Revision::new(persisted.writes as u64).unwrap())
        }
    }

    fn open_store(
        state: Rc<RefCell<Persisted>>,
    ) -> impl FnMut() -> Result<TestStore, PreferencesError> {
        move || Ok(TestStore(state.clone()))
    }

    thread_local! {
        static PASSWORD_CALLS: RefCell<usize> = const { RefCell::new(0) };
    }

    fn record_password_change(_: &[u8], _: &[u8]) -> PasswordResult {
        PASSWORD_CALLS.with(|calls| *calls.borrow_mut() += 1);
        PasswordResult::Changed
    }

    #[test]
    fn focused_settings_input_uses_semantic_commands_and_leaves_passwords_to_c1() {
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let mut open = open_store(persisted.clone());
        let mut mirror = |_| Ok(());
        PASSWORD_CALLS.with(|calls| *calls.borrow_mut() = 0);
        let mut change = record_password_change;
        let mut surface = SettingsSurface::open(SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });

        for _ in 0..3 {
            assert_eq!(
                surface.handle_focused_input(SettingsSurfaceInput::FocusNext),
                SettingsSurfaceAction::Redraw(surface.preferences())
            );
        }
        assert_eq!(
            surface.handle_focused_input(SettingsSurfaceInput::Activate),
            SettingsSurfaceAction::Redraw(Preferences {
                locale: Locale::EnUs,
                theme: ThemeMode::Dark,
            })
        );
        assert_eq!(persisted.borrow().writes, 1);
        assert_eq!(
            surface.handle_focused_input(SettingsSurfaceInput::FocusNext),
            SettingsSurfaceAction::Redraw(surface.preferences())
        );
        assert_eq!(
            surface.handle_focused_input(SettingsSurfaceInput::Activate),
            SettingsSurfaceAction::PasswordChangeRequested
        );
        assert_eq!(PASSWORD_CALLS.with(|calls| *calls.borrow()), 0);
        assert_eq!(persisted.borrow().writes, 1);
    }

    #[test]
    fn copied_frame_has_fixed_rgba8_size_and_matches_the_native_settings_surface() {
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let mut open = open_store(persisted.clone());
        let mut mirror = |_| Ok(());
        let mut change = |_: &[u8], _: &[u8]| PasswordResult::Unavailable;
        let surface = SettingsSurface::open(SettingsRuntime {
            pre_login_locale: Locale::JaJp,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });

        let mut copied = vec![0_u8; SETTINGS_SURFACE_RGBA8_BYTES];
        assert_eq!(surface.copy_rgba8_frame(&mut copied), Ok(()));
        assert_eq!(
            copied.len(),
            SETTINGS_SURFACE_WIDTH * SETTINGS_SURFACE_HEIGHT * 4
        );
        assert!(copied.len() <= 256 * 1024);
        assert!(copied
            .chunks_exact(4)
            .any(|pixel| pixel.iter().any(|byte| *byte != 0)));

        let mut native_pixels = vec![0_u32; SETTINGS_SURFACE_WIDTH * SETTINGS_SURFACE_HEIGHT];
        surface.panel.render(&mut Painter::new(&mut native_pixels));
        for (pixel, copied_pixel) in native_pixels.into_iter().zip(copied.chunks_exact(4)) {
            let expected = pixel.to_le_bytes();
            assert_eq!(copied_pixel, expected.as_slice());
        }

        let mut short = vec![0_u8; SETTINGS_SURFACE_RGBA8_BYTES - 1];
        assert_eq!(
            surface.copy_rgba8_frame(&mut short),
            Err(SurfaceRenderError::WrongBufferLength {
                expected: SETTINGS_SURFACE_RGBA8_BYTES,
                actual: SETTINGS_SURFACE_RGBA8_BYTES - 1,
            })
        );

        assert_eq!(
            surface.preferences(),
            Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Light,
            }
        );
    }
}
