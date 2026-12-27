//! Product-capable Settings screen state machine.
//!
//! The desktop owns event delivery, rendering, and applying the returned
//! preferences. This view only uses the already-issued Settings runtime; it
//! does not create a storage root, session, or authentication decision.

use super::{
    panel::{SettingsAction, SettingsPanel},
    password::PasswordPanel,
    preferences::Preferences,
    runtime::{PreferencesPersistence, SettingsRuntime, SettingsSession},
};
use libnagi::InputEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsViewAction {
    Ignored,
    Redraw(Preferences),
    Close,
}

pub(crate) struct SettingsView<'a, S: PreferencesPersistence> {
    session: SettingsSession<'a, S>,
    panel: SettingsPanel,
    password: Option<PasswordPanel>,
}

impl<'a, S: PreferencesPersistence> SettingsView<'a, S> {
    pub(crate) fn open(runtime: SettingsRuntime<'a, S>) -> Self {
        let session = SettingsSession::open(runtime);
        let panel = session.panel();
        Self {
            session,
            panel,
            password: None,
        }
    }

    pub(crate) fn preferences(&self) -> Preferences {
        self.session.preferences()
    }

    pub(crate) fn input_lost(&mut self) -> bool {
        let Some(panel) = &mut self.password else {
            return false;
        };
        panel.input_lost();
        true
    }

    pub(crate) fn handle_key(&mut self, event: InputEvent) -> SettingsViewAction {
        if let Some(form) = self.password.as_mut() {
            let before = form.appearance();
            let close = {
                let session = &mut self.session;
                form.on_key(event, |current, next| {
                    session.change_password(current, next)
                })
            };
            let changed = before != form.appearance();
            if close {
                self.password = None;
            }
            return if close || changed {
                SettingsViewAction::Redraw(self.preferences())
            } else {
                SettingsViewAction::Ignored
            };
        }

        match self.panel.on_key(event) {
            SettingsAction::Ignored => SettingsViewAction::Ignored,
            SettingsAction::Close => SettingsViewAction::Close,
            SettingsAction::Redraw => SettingsViewAction::Redraw(self.preferences()),
            SettingsAction::ChangePassword => {
                self.password = Some(PasswordPanel::new());
                SettingsViewAction::Redraw(self.preferences())
            }
            action @ (SettingsAction::Save(_)
            | SettingsAction::SaveProfileChoice(_)
            | SettingsAction::Reload) => {
                self.session.update(action, &mut self.panel);
                SettingsViewAction::Redraw(self.preferences())
            }
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "m10-desktop"))]
    pub(crate) fn render(&self, painter: &mut crate::ui::Painter<'_>) {
        if let Some(password) = &self.password {
            password.render(painter, self.preferences().locale, self.preferences().theme);
        } else {
            self.panel.render(painter);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_store::{
        panel::SettingsStatus,
        preferences::{PreferencesError, ReadPreferences},
        runtime::PasswordResult,
    };
    use libnagi::{INPUT_EVENT_KEY, INPUT_KEY_ENTER, INPUT_KEY_TAB};
    use nagi_localization::Locale;
    use nagi_persistence_contract::Revision;
    use nagi_ui::ThemeMode;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    thread_local! {
        static PASSWORD_CALLS: RefCell<Vec<(Vec<u8>, Vec<u8>)>> = RefCell::new(Vec::new());
    }

    fn unavailable_password_change(_: &[u8], _: &[u8]) -> PasswordResult {
        PasswordResult::Unavailable
    }

    fn record_password_change(current: &[u8], next: &[u8]) -> PasswordResult {
        PASSWORD_CALLS.with(|calls| {
            calls.borrow_mut().push((current.to_vec(), next.to_vec()));
        });
        PasswordResult::Changed
    }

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

    fn key(code: u16) -> InputEvent {
        InputEvent {
            event_type: INPUT_EVENT_KEY,
            code,
            value: 1,
        }
    }

    fn open_password_panel<S: PreferencesPersistence>(view: &mut SettingsView<'_, S>) {
        for _ in 0..4 {
            view.handle_key(key(INPUT_KEY_TAB));
        }
        assert!(matches!(
            view.handle_key(key(INPUT_KEY_ENTER)),
            SettingsViewAction::Redraw(_)
        ));
    }

    fn submit_valid_password_change<S: PreferencesPersistence>(
        view: &mut SettingsView<'_, S>,
    ) -> SettingsViewAction {
        for code in [30, 30, 30, 30, INPUT_KEY_ENTER] {
            view.handle_key(key(code));
        }
        for _ in 0..8 {
            view.handle_key(key(48));
        }
        view.handle_key(key(INPUT_KEY_ENTER));
        for _ in 0..8 {
            view.handle_key(key(48));
        }
        view.handle_key(key(INPUT_KEY_ENTER))
    }

    #[test]
    fn screen_saves_and_restores_japanese_dark_preferences_through_owner_callbacks() {
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let mirrored = Rc::new(RefCell::new(Vec::new()));
        let open_state = persisted.clone();
        let mut open = move || Ok(TestStore(open_state.clone()));
        let mirror_state = mirrored.clone();
        let mut mirror = move |locale| {
            mirror_state.borrow_mut().push(locale);
            Ok(())
        };
        let mut change = unavailable_password_change;
        let mut view = SettingsView::open(SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });

        assert_eq!(
            view.handle_key(key(INPUT_KEY_TAB)),
            SettingsViewAction::Redraw(view.preferences())
        );
        assert_eq!(
            view.handle_key(key(INPUT_KEY_ENTER)),
            SettingsViewAction::Redraw(Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Light,
            })
        );
        assert_eq!(
            view.handle_key(key(INPUT_KEY_TAB)),
            SettingsViewAction::Redraw(view.preferences())
        );
        assert_eq!(
            view.handle_key(key(INPUT_KEY_TAB)),
            SettingsViewAction::Redraw(view.preferences())
        );
        assert_eq!(
            view.handle_key(key(INPUT_KEY_ENTER)),
            SettingsViewAction::Redraw(Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Dark,
            })
        );
        assert_eq!(persisted.borrow().writes, 2);
        assert_eq!(*mirrored.borrow(), [Locale::JaJp, Locale::JaJp]);
        drop(view);

        let open_state = persisted.clone();
        let mut open = move || Ok(TestStore(open_state.clone()));
        let mirror_state = mirrored.clone();
        let mut mirror = move |locale| {
            mirror_state.borrow_mut().push(locale);
            Ok(())
        };
        let mut change = unavailable_password_change;
        let reopened = SettingsView::open(SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });
        assert_eq!(
            reopened.preferences(),
            Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Dark,
            }
        );
        assert_eq!(mirrored.borrow().last(), Some(&Locale::JaJp));
    }

    #[test]
    fn screen_forwards_normal_password_form_to_the_issued_owner_callback_once() {
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let open_state = persisted.clone();
        let mut open = move || Ok(TestStore(open_state.clone()));
        let mut mirror = |_| Ok(());
        PASSWORD_CALLS.with(|calls| calls.borrow_mut().clear());
        let mut change = record_password_change;
        let mut view = SettingsView::open(SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });

        for _ in 0..4 {
            view.handle_key(key(INPUT_KEY_TAB));
        }
        assert!(matches!(
            view.handle_key(key(INPUT_KEY_ENTER)),
            SettingsViewAction::Redraw(_)
        ));

        for code in [30, 30, 30, 30, INPUT_KEY_ENTER] {
            view.handle_key(key(code));
        }
        for _ in 0..8 {
            view.handle_key(key(48));
        }
        view.handle_key(key(INPUT_KEY_ENTER));
        for _ in 0..8 {
            view.handle_key(key(48));
        }
        assert!(matches!(
            view.handle_key(key(INPUT_KEY_ENTER)),
            SettingsViewAction::Redraw(_)
        ));

        assert_eq!(
            PASSWORD_CALLS.with(|calls| calls.borrow().clone()),
            [(b"aaaa".to_vec(), b"bbbbbbbb".to_vec())]
        );
        assert!(matches!(
            view.handle_key(key(INPUT_KEY_ENTER)),
            SettingsViewAction::Redraw(_)
        ));
        assert!(matches!(
            view.handle_key(key(INPUT_KEY_TAB)),
            SettingsViewAction::Redraw(_)
        ));
        assert_eq!(
            view.preferences(),
            Preferences {
                locale: Locale::EnUs,
                theme: ThemeMode::Light,
            }
        );
        assert_eq!(view.session.status(), SettingsStatus::Idle);
        assert_eq!(persisted.borrow().writes, 0);
    }

    #[test]
    fn retryable_password_failures_keep_the_form_open_and_unknown_stays_distinct() {
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let open_state = persisted.clone();
        let mut open = move || Ok(TestStore(open_state.clone()));
        let mut mirror = |_| Ok(());
        let result = Cell::new(PasswordResult::WrongCurrent);
        let calls = Cell::new(0);
        let mut change = |_: &[u8], _: &[u8]| {
            calls.set(calls.get() + 1);
            result.get()
        };
        let mut view = SettingsView::open(SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });

        open_password_panel(&mut view);
        for (outcome, expected_status) in [
            (PasswordResult::WrongCurrent, "login.error.wrong"),
            (PasswordResult::Wait, "login.error.wait"),
            (PasswordResult::Same, "settings.password.error.same"),
            (PasswordResult::Invalid, "login.error.short"),
            (PasswordResult::Unavailable, "settings.password.error.save"),
        ] {
            result.set(outcome);
            assert!(matches!(
                submit_valid_password_change(&mut view),
                SettingsViewAction::Redraw(_)
            ));
            let password = view.password.as_ref().unwrap();
            assert_eq!(
                password.appearance(),
                (0, [false; 3], Some(expected_status), false)
            );
        }

        result.set(PasswordResult::OutcomeUnknown);
        assert!(matches!(
            submit_valid_password_change(&mut view),
            SettingsViewAction::Redraw(_)
        ));
        assert_eq!(
            view.password.as_ref().unwrap().appearance(),
            (0, [false; 3], Some("settings.password.error.unknown"), true)
        );
        assert_eq!(view.handle_key(key(30)), SettingsViewAction::Ignored);
        assert!(matches!(
            view.handle_key(key(INPUT_KEY_ENTER)),
            SettingsViewAction::Redraw(_)
        ));
        assert!(view.password.is_none());
        assert_eq!(calls.get(), 6);
    }

    #[test]
    fn input_lost_clears_password_fields_before_the_owner_callback() {
        let persisted = Rc::new(RefCell::new(Persisted::default()));
        let open_state = persisted.clone();
        let mut open = move || Ok(TestStore(open_state.clone()));
        let mut mirror = |_| Ok(());
        let calls = Cell::new(0);
        let mut change = |_: &[u8], _: &[u8]| {
            calls.set(calls.get() + 1);
            PasswordResult::Changed
        };
        let mut view = SettingsView::open(SettingsRuntime {
            pre_login_locale: Locale::EnUs,
            open: &mut open,
            mirror_locale: &mut mirror,
            change_password: &mut change,
        });

        open_password_panel(&mut view);
        for code in [30, 30, 30, 30, INPUT_KEY_ENTER] {
            view.handle_key(key(code));
        }
        for _ in 0..8 {
            view.handle_key(key(48));
        }
        view.handle_key(key(INPUT_KEY_ENTER));
        for _ in 0..8 {
            view.handle_key(key(48));
        }
        assert_eq!(
            view.password.as_ref().unwrap().appearance(),
            (2, [true; 3], None, false)
        );

        assert!(view.input_lost());
        assert_eq!(
            view.password.as_ref().unwrap().appearance(),
            (0, [false; 3], Some("login.error.input_lost"), false)
        );
        assert_eq!(
            view.handle_key(key(INPUT_KEY_ENTER)),
            SettingsViewAction::Ignored
        );
        assert_eq!(view.handle_key(key(30)), SettingsViewAction::Ignored);
        assert_eq!(calls.get(), 0);
    }
}
