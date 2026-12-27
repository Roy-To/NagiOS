//! OS-owned desktop login (ADR 0063).
//!
//! First run creates the owner account; later boots unlock it. The screen
//! is drawn by init and takes every key event until the user is signed in.
//! Only a salted PBKDF2 credential is written to User Data
//! (`owner-account`); the password itself is never stored and is cleared
//! from memory once it has been checked.

use libnagi::credential::{
    AccountRecord, AccountRecordError, Credential, ACCOUNT_RECORD_BYTES, DEFAULT_ITERATIONS,
    SALT_BYTES,
};
use libnagi::login::{
    decode_login_failures, encode_login_failures, ChangeAction, ChangeField, ChangeProblem,
    LanguagePicker, LoginAction, LoginField, LoginForm, LoginMode, LoginProblem, LoginThrottle,
    PasswordChangeForm, PickerAction, FREE_ATTEMPTS,
};
use libnagi::security::{AccountStore, Role, Session};
use libnagi::storage::{StorageError, SyscallBlockDevice, Vfs, MAX_SMALL_FILE_SIZE};
use libnagi::InputEvent;
use nagi_localization::Locale;
use nagi_ui::{color, ColorRole, ThemeMode};

use crate::ui::{Painter, Rect};

type UserDataVolume = Vfs<SyscallBlockDevice>;

const ACCOUNT_PATH: &[u8] = b"owner-account";
/// A changed account record is written here first, then swapped in with one
/// directory update (ADR 0066).
const ACCOUNT_NEXT_PATH: &[u8] = b"owner-account-next";
/// Consecutive failed unlocks, kept across restarts (ADR 0064).
const THROTTLE_PATH: &[u8] = b"login-throttle";

/// Monotonic milliseconds since boot (10 ms timer ticks).
fn now_ms() -> u64 {
    libnagi::time_ticks().saturating_mul(10)
}
const THEME: ThemeMode = ThemeMode::Light;
const PANEL: Rect = Rect::new(40, 30, 240, 140);
const FIELD_WIDTH: i32 = 200;
const FIELD_HEIGHT: i32 = 16;

pub enum LoginStart {
    Create,
    Unlock(AccountRecord),
    /// The account file exists but is unreadable or corrupt. Nothing can
    /// sign in; the screen stays locked and Recovery is the way out.
    Unavailable,
}

pub enum LoginOutcome {
    Ignored,
    Changed,
    /// First run: the user chose the system language (M29 onboarding).
    LanguageChosen(Locale),
    SignedIn(Session),
}

enum ScreenAction {
    Ignored,
    Changed,
    LanguageChosen(Locale),
    Create,
    Unlock,
}

/// Languages offered on first run, in display order.
const LANGUAGES: [Locale; 2] = [Locale::EnUs, Locale::JaJp];
const LANGUAGE_OPTIONS: [Rect; 2] = [Rect::new(60, 72, 200, 22), Rect::new(60, 102, 200, 22)];

pub struct LoginScreen {
    /// First run starts with the language step.
    language: Option<LanguagePicker>,
    form: LoginForm,
    account: Option<AccountRecord>,
    unavailable: bool,
    throttle: LoginThrottle,
    /// Whether "retry allowed" has been reported for the current wait.
    retry_announced: bool,
}

impl LoginScreen {
    pub fn new(start: LoginStart) -> Self {
        match start {
            LoginStart::Create => Self {
                language: Some(LanguagePicker::new(LANGUAGES.len(), 0)),
                form: LoginForm::create(),
                account: None,
                unavailable: false,
                throttle: LoginThrottle::resume(0, 0),
                retry_announced: true,
            },
            LoginStart::Unlock(record) => Self {
                language: None,
                form: LoginForm::unlock(),
                account: Some(record),
                unavailable: false,
                throttle: LoginThrottle::resume(0, 0),
                retry_announced: true,
            },
            LoginStart::Unavailable => Self {
                language: None,
                form: LoginForm::unlock(),
                account: None,
                unavailable: true,
                throttle: LoginThrottle::resume(0, 0),
                retry_announced: true,
            },
        }
    }

    /// Restore the persisted failure count. A count past the free attempts
    /// waits from this boot, so restarting does not skip the wait.
    pub fn resume_throttle(&mut self, volume: &mut UserDataVolume) {
        if self.form.mode() != LoginMode::Unlock {
            return;
        }
        let failures = load_failures(volume);
        self.throttle = LoginThrottle::resume(failures, now_ms());
        if failures > 0 {
            say_number(
                b"Nagi login throttle restored failures=",
                u64::from(failures),
            );
        }
        // The notice appears only when someone tries during the wait.
        if !self.throttle.allows(now_ms()) {
            self.retry_announced = false;
        }
    }

    /// Clear the wait notice once attempts are allowed again. Returns
    /// whether the screen changed.
    pub fn tick(&mut self) -> bool {
        if self.retry_announced || !self.throttle.allows(now_ms()) {
            return false;
        }
        self.retry_announced = true;
        libnagi::console_write(b"Nagi login retry allowed\r\n");
        self.form.clear_throttle_notice()
    }

    /// Whether a sign-in wait is running, so the desktop polls `tick`.
    pub const fn is_waiting(&self) -> bool {
        !self.retry_announced
    }

    pub fn mode(&self) -> LoginMode {
        self.form.mode()
    }

    /// Start the language step with `locale` focused.
    pub fn focus_language(&mut self, locale: Locale) {
        if let Some(index) = LANGUAGES.iter().position(|offered| *offered == locale) {
            if self.language.is_some() {
                self.language = Some(LanguagePicker::new(LANGUAGES.len(), index));
            }
        }
    }

    pub fn render(&self, painter: &mut Painter<'_>, locale: Locale) {
        self.render_with_account_name(
            painter,
            locale,
            self.account.as_ref().map(AccountRecord::name),
        );
    }

    fn render_with_account_name(
        &self,
        painter: &mut Painter<'_>,
        locale: Locale,
        account_name: Option<&[u8]>,
    ) {
        if let Some(picker) = &self.language {
            self.render_language(painter, locale, picker);
            return;
        }
        let text = color(THEME, ColorRole::TextPrimary).to_pixel();
        let border = color(THEME, ColorRole::BorderStrong).to_pixel();
        let focus = color(THEME, ColorRole::Focus).to_pixel();
        painter.fill(
            Rect::new(0, 0, 320, 200),
            color(THEME, ColorRole::Canvas).to_pixel(),
        );
        painter.fill(PANEL, color(THEME, ColorRole::Surface).to_pixel());
        painter.frame(PANEL, border);
        painter.fill(
            Rect::new(PANEL.x + 1, PANEL.y + 1, PANEL.width - 2, 16),
            color(THEME, ColorRole::Accent).to_pixel(),
        );
        let title = match self.form.mode() {
            LoginMode::Create => "login.title.create",
            LoginMode::Unlock => "login.title.unlock",
        };
        painter.text(
            PANEL.x + 8,
            PANEL.y + 5,
            nagi_localization::text(locale, title).as_bytes(),
            color(THEME, ColorRole::TextOnAccent).to_pixel(),
        );
        let mut y = PANEL.y + 24;
        let fields: &[(LoginField, &str)] = match self.form.mode() {
            LoginMode::Create => &[
                (LoginField::Name, "login.name"),
                (LoginField::Password, "login.password"),
                (LoginField::Confirm, "login.confirm"),
            ],
            LoginMode::Unlock => &[(LoginField::Password, "login.password")],
        };
        if let (LoginMode::Unlock, Some(account_name)) = (self.form.mode(), account_name) {
            painter.text(PANEL.x + 20, y, account_name, text);
            y += 14;
        }
        for (field, label) in fields {
            painter.text(
                PANEL.x + 20,
                y,
                nagi_localization::text(locale, label).as_bytes(),
                text,
            );
            let rect = Rect::new(PANEL.x + 20, y + 9, FIELD_WIDTH, FIELD_HEIGHT);
            painter.fill(rect, color(THEME, ColorRole::SurfaceRaised).to_pixel());
            painter.frame(
                rect,
                if self.form.focus() == *field {
                    focus
                } else {
                    border
                },
            );
            let length = self.form.length(*field).min(26);
            let mut content = [b'*'; 26];
            if *field == LoginField::Name {
                content[..length].copy_from_slice(&self.form.name()[..length]);
            }
            painter.text(rect.x + 4, rect.y + 5, &content[..length], text);
            y += 30;
        }
        let problem = if self.unavailable {
            Some("login.error.wrong")
        } else {
            self.form.problem().map(|problem| match problem {
                LoginProblem::InvalidName => "login.error.name",
                LoginProblem::PasswordTooShort => "login.error.short",
                LoginProblem::PasswordMismatch => "login.error.mismatch",
                LoginProblem::WrongPassword => "login.error.wrong",
                LoginProblem::TooManyAttempts => "login.error.wait",
            })
        };
        if let Some(key) = problem {
            painter.text(
                PANEL.x + 20,
                PANEL.y + PANEL.height - 12,
                nagi_localization::text(locale, key).as_bytes(),
                color(THEME, ColorRole::Danger).to_pixel(),
            );
        }
    }

    fn render_language(&self, painter: &mut Painter<'_>, locale: Locale, picker: &LanguagePicker) {
        let text = color(THEME, ColorRole::TextPrimary).to_pixel();
        let border = color(THEME, ColorRole::BorderStrong).to_pixel();
        painter.fill(
            Rect::new(0, 0, 320, 200),
            color(THEME, ColorRole::Canvas).to_pixel(),
        );
        painter.fill(PANEL, color(THEME, ColorRole::Surface).to_pixel());
        painter.frame(PANEL, border);
        painter.fill(
            Rect::new(PANEL.x + 1, PANEL.y + 1, PANEL.width - 2, 16),
            color(THEME, ColorRole::Accent).to_pixel(),
        );
        painter.text(
            PANEL.x + 8,
            PANEL.y + 5,
            nagi_localization::text(locale, "login.language.title").as_bytes(),
            color(THEME, ColorRole::TextOnAccent).to_pixel(),
        );
        for (index, (offered, rect)) in LANGUAGES.iter().zip(LANGUAGE_OPTIONS).enumerate() {
            painter.fill(rect, color(THEME, ColorRole::SurfaceRaised).to_pixel());
            let focused = picker.focus() == index;
            painter.frame(
                rect,
                if focused {
                    color(THEME, ColorRole::Focus).to_pixel()
                } else {
                    border
                },
            );
            if focused {
                painter.frame(
                    Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height - 2),
                    color(THEME, ColorRole::Focus).to_pixel(),
                );
            }
            // Each language is named in itself.
            let key = match offered {
                Locale::EnUs => "desktop.settings.option.en-US",
                Locale::JaJp => "desktop.settings.option.ja-JP",
            };
            painter.text(
                rect.x + 8,
                rect.y + 8,
                nagi_localization::text(*offered, key).as_bytes(),
                text,
            );
        }
    }

    pub fn handle_event(&mut self, event: InputEvent, volume: &mut UserDataVolume) -> LoginOutcome {
        match self.handle_screen_event(event) {
            ScreenAction::Ignored => LoginOutcome::Ignored,
            ScreenAction::Changed => LoginOutcome::Changed,
            ScreenAction::LanguageChosen(locale) => LoginOutcome::LanguageChosen(locale),
            ScreenAction::Create => self.create(volume),
            ScreenAction::Unlock => self.unlock(volume),
        }
    }

    fn handle_screen_event(&mut self, event: InputEvent) -> ScreenAction {
        if event.event_type != libnagi::INPUT_EVENT_KEY || self.unavailable {
            return ScreenAction::Ignored;
        }
        if let Some(picker) = &mut self.language {
            return match picker.handle_key(event.code, event.value != 0) {
                PickerAction::Ignored => ScreenAction::Ignored,
                PickerAction::Changed => ScreenAction::Changed,
                PickerAction::Chosen(index) => {
                    self.language = None;
                    ScreenAction::LanguageChosen(LANGUAGES[index.min(LANGUAGES.len() - 1)])
                }
            };
        }
        match self.form.handle_key(event.code, event.value != 0) {
            LoginAction::Ignored => ScreenAction::Ignored,
            LoginAction::Changed => ScreenAction::Changed,
            LoginAction::Create => ScreenAction::Create,
            LoginAction::Unlock => ScreenAction::Unlock,
        }
    }

    fn derive_account_record(&self) -> Option<AccountRecord> {
        let mut salt = [0; SALT_BYTES];
        let credential = fill_password_salt(&mut salt)
            .then(|| Credential::derive(self.form.password(), salt, DEFAULT_ITERATIONS))
            .flatten()?;
        AccountRecord::new(self.form.name(), credential).ok()
    }

    fn create(&mut self, volume: &mut UserDataVolume) -> LoginOutcome {
        let Some(record) = self.derive_account_record() else {
            self.form.clear_secrets();
            libnagi::console_write(b"Nagi login owner creation FAIL credential\r\n");
            return LoginOutcome::Changed;
        };
        if !persist(volume, &record) {
            self.form.clear_secrets();
            libnagi::console_write(b"Nagi login owner creation FAIL storage\r\n");
            return LoginOutcome::Changed;
        }
        libnagi::console_write(b"Nagi login owner created PASS name=");
        libnagi::console_write(record.name());
        libnagi::console_write(b"\r\n");
        self.account = Some(record);
        self.sign_in(record)
    }

    fn unlock(&mut self, volume: &mut UserDataVolume) -> LoginOutcome {
        let Some(record) = self.account else {
            return LoginOutcome::Ignored;
        };
        let now = now_ms();
        // While throttled the password is not even checked (ADR 0064).
        if !self.throttle.allows(now) {
            self.form.throttled();
            say_number(
                b"Nagi login throttled remaining_ms=",
                self.throttle.remaining_ms(now),
            );
            return LoginOutcome::Changed;
        }
        let outcome = self.sign_in(record);
        match outcome {
            LoginOutcome::SignedIn(_) => {
                self.throttle.record_success();
                if !store_failures(volume, 0) {
                    libnagi::console_write(b"Nagi login throttle persistence FAIL\r\n");
                }
            }
            _ => {
                self.throttle.record_failure(now_ms());
                if !store_failures(volume, self.throttle.failures()) {
                    libnagi::console_write(b"Nagi login throttle persistence FAIL\r\n");
                }
                if self.throttle.failures() >= FREE_ATTEMPTS {
                    self.retry_announced = false;
                    say_number(
                        b"Nagi login throttle engaged failures=",
                        u64::from(self.throttle.failures()),
                    );
                }
            }
        }
        outcome
    }

    /// Authenticate the typed password against the stored credential and
    /// bind a session to it; the password is cleared either way.
    fn sign_in(&mut self, record: AccountRecord) -> LoginOutcome {
        let mut accounts = AccountStore::new();
        let session = accounts
            .add_account_with_credential(record.name(), Role::Owner, record.credential)
            .ok()
            .and_then(|()| {
                accounts
                    .authenticate(record.name(), self.form.password())
                    .ok()
            });
        match session {
            Some(session) => {
                self.form.clear_secrets();
                libnagi::console_write(b"Nagi login unlocked PASS\r\n");
                LoginOutcome::SignedIn(session)
            }
            None => {
                self.form.reject();
                libnagi::console_write(b"Nagi login unlock REJECTED\r\n");
                LoginOutcome::Changed
            }
        }
    }
}

#[cfg(target_os = "nagi")]
fn fill_password_salt(salt: &mut [u8; SALT_BYTES]) -> bool {
    libnagi::random_fill(salt)
}

#[cfg(target_os = "linux")]
pub(crate) fn fill_password_salt(salt: &mut [u8; SALT_BYTES]) -> bool {
    unsafe extern "C" {
        fn getentropy(buffer: *mut std::ffi::c_void, length: usize) -> std::ffi::c_int;
    }
    // getentropy waits for the kernel entropy source and fills the entire buffer.
    unsafe { getentropy(salt.as_mut_ptr().cast(), salt.len()) == 0 }
}

/// The Linux first-run display uses the same language picker, form and
/// rendering as the desktop screen. The normal boot owner supplies the
/// persistence callback, which receives only the derived account record.
#[cfg(all(target_os = "linux", linux_task24_initial_login_runtime))]
pub(crate) struct LinuxOwnerUnlock<'a> {
    screen: LoginScreen,
    account_name: &'a [u8],
    locale: Locale,
    started_at: std::time::Instant,
}

#[cfg(all(target_os = "linux", linux_task24_initial_login_runtime))]
impl<'a> LinuxOwnerUnlock<'a> {
    pub(crate) fn new(account_name: &'a [u8], locale: Locale) -> Self {
        let mut screen = LoginScreen::new(LoginStart::Unavailable);
        screen.unavailable = false;
        Self {
            screen,
            account_name,
            locale,
            started_at: std::time::Instant::now(),
        }
    }

    pub(crate) fn render(&self, painter: &mut Painter<'_>) {
        self.screen
            .render_with_account_name(painter, self.locale, Some(self.account_name));
    }

    fn monotonic_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    pub(crate) fn resume_throttle(&mut self, failures: u32) {
        self.screen.throttle = LoginThrottle::resume(failures, self.monotonic_ms());
        self.screen.retry_announced = self.screen.throttle.allows(self.monotonic_ms());
    }

    pub(crate) fn rejected(&mut self, failures: u32) {
        self.screen.form.reject();
        self.resume_throttle(failures);
    }

    pub(crate) fn succeeded(&mut self) {
        self.screen.form.clear_secrets();
        self.screen.throttle.record_success();
        self.screen.retry_announced = true;
    }

    pub(crate) fn clear_secrets(&mut self) {
        self.screen.form.clear_secrets();
    }

    #[cfg(any(nagi_release_build, test))]
    pub(crate) fn reset_after_input_loss(&mut self) {
        self.clear_secrets();
        // Unlock has no held-modifier state; reset its entire input form.
        // Throttle and account identity belong to the surrounding screen.
        self.screen.form = LoginForm::unlock();
    }

    pub(crate) fn remaining_wait(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.screen.throttle.remaining_ms(self.monotonic_ms()))
    }

    pub(crate) fn tick(&mut self) -> bool {
        if self.screen.retry_announced || !self.remaining_wait().is_zero() {
            return false;
        }
        self.screen.retry_announced = true;
        self.screen.form.clear_throttle_notice();
        true
    }

    pub(crate) fn handle_event<E>(
        &mut self,
        event: InputEvent,
        submit: impl FnOnce(&[u8], &[u8]) -> Result<(), E>,
    ) -> LinuxRegistrationOutcome<E> {
        self.handle_event_at(event, self.monotonic_ms(), submit)
    }

    fn handle_event_at<E>(
        &mut self,
        event: InputEvent,
        now_ms: u64,
        submit: impl FnOnce(&[u8], &[u8]) -> Result<(), E>,
    ) -> LinuxRegistrationOutcome<E> {
        match self.screen.handle_screen_event(event) {
            ScreenAction::Changed => LinuxRegistrationOutcome::Redraw,
            ScreenAction::Unlock => {
                if !self.screen.throttle.allows(now_ms) {
                    self.screen.form.throttled();
                    return LinuxRegistrationOutcome::Redraw;
                }
                let result = submit(self.account_name, self.screen.form.password());
                self.screen.form.clear_secrets();
                LinuxRegistrationOutcome::Submitted(result)
            }
            _ => LinuxRegistrationOutcome::Ignored,
        }
    }
}

#[cfg(all(target_os = "linux", linux_task24_initial_login_runtime))]
impl Drop for LinuxOwnerUnlock<'_> {
    fn drop(&mut self) {
        self.screen.form.clear_secrets();
    }
}

#[cfg(all(test, target_os = "linux", linux_task24_initial_login_runtime))]
mod task24_unlock_tests {
    use super::*;
    use libnagi::credential::MIN_ITERATIONS;

    #[test]
    fn linux_unlock_uses_the_selected_locale_when_rendered() {
        let mut english = vec![0; 320 * 200];
        let mut japanese = vec![0; 320 * 200];
        LinuxOwnerUnlock::new(b"fixture", Locale::EnUs).render(&mut Painter::new(&mut english));
        LinuxOwnerUnlock::new(b"fixture", Locale::JaJp).render(&mut Painter::new(&mut japanese));
        assert_ne!(english, japanese);
    }

    #[test]
    fn task24_wrong_input_clears_form_and_next_input_issues_one_fixture_session() {
        let mut unlock = LinuxOwnerUnlock::new(b"fixture", Locale::EnUs);
        let mut accounts = AccountStore::new();
        let credential = Credential::derive(b"aaaa", [7; SALT_BYTES], MIN_ITERATIONS).unwrap();
        accounts
            .add_account_with_credential(b"fixture", Role::Owner, credential)
            .unwrap();
        let key = |code| InputEvent {
            event_type: libnagi::INPUT_EVENT_KEY,
            code,
            value: 1,
        };
        let mut issued = 0;
        for (code, accepted) in [(48, false), (30, true)] {
            for _ in 0..4 {
                assert!(matches!(
                    unlock.handle_event_at(key(code), 0, |_, _| unreachable!()),
                    LinuxRegistrationOutcome::<()>::Redraw
                ));
            }
            let outcome =
                unlock.handle_event_at(key(libnagi::INPUT_KEY_ENTER), 0, |name, secret| {
                    accounts.authenticate(name, secret).map(|_| issued += 1)
                });
            assert_eq!(
                matches!(outcome, LinuxRegistrationOutcome::Submitted(Ok(()))),
                accepted
            );
            assert_eq!(unlock.screen.form.length(LoginField::Password), 0);
            if accepted {
                unlock.succeeded();
                assert_eq!(unlock.screen.throttle.failures(), 0);
            } else {
                assert!(matches!(
                    outcome,
                    LinuxRegistrationOutcome::Submitted(Err(_))
                ));
                assert_eq!(issued, 0);
                unlock.rejected(1);
                assert_eq!(unlock.screen.throttle.failures(), 1);
                assert!(matches!(
                    unlock.screen.form.problem(),
                    Some(LoginProblem::WrongPassword)
                ));
            }
        }
        assert_eq!(issued, 1);
    }

    #[test]
    fn unlock_input_loss_discards_partial_secret_and_preserves_throttle() {
        let mut unlock = LinuxOwnerUnlock::new(b"fixture", Locale::EnUs);
        unlock.screen.throttle = LoginThrottle::resume(FREE_ATTEMPTS, 0);
        let key = |code| InputEvent {
            event_type: libnagi::INPUT_EVENT_KEY,
            code,
            value: 1,
        };
        let _: LinuxRegistrationOutcome<()> =
            unlock.handle_event_at(key(30), 4_999, |_, _| unreachable!());
        assert_eq!(unlock.screen.form.length(LoginField::Password), 1);
        unlock.reset_after_input_loss();
        assert_eq!(unlock.screen.form.length(LoginField::Password), 0);
        assert_eq!(unlock.screen.throttle.failures(), FREE_ATTEMPTS);

        let mut attempts = 0;
        let _ = unlock.handle_event_at(key(libnagi::INPUT_KEY_ENTER), 4_999, |_, _| {
            attempts += 1;
            Ok::<_, ()>(())
        });
        assert_eq!(attempts, 0);
        let _: LinuxRegistrationOutcome<()> =
            unlock.handle_event_at(key(48), 5_000, |_, _| unreachable!());
        let outcome =
            unlock.handle_event_at(key(libnagi::INPUT_KEY_ENTER), 5_000, |name, password| {
                assert_eq!(name, b"fixture");
                assert_eq!(password, b"b");
                Ok::<_, ()>(())
            });
        assert!(matches!(
            outcome,
            LinuxRegistrationOutcome::Submitted(Ok(()))
        ));
    }

    #[test]
    fn task24_restored_wait_refuses_input_before_submit() {
        let mut unlock = LinuxOwnerUnlock::new(b"fixture", Locale::EnUs);
        unlock.screen.throttle = LoginThrottle::resume(FREE_ATTEMPTS, 0);
        let key = |code| InputEvent {
            event_type: libnagi::INPUT_EVENT_KEY,
            code,
            value: 1,
        };
        assert!(matches!(
            unlock.handle_event_at(key(30), 4_999, |_, _| unreachable!()),
            LinuxRegistrationOutcome::<()>::Redraw
        ));
        assert!(matches!(
            unlock.handle_event_at(key(libnagi::INPUT_KEY_ENTER), 4_999, |_, _| unreachable!()),
            LinuxRegistrationOutcome::<()>::Redraw
        ));
        assert_eq!(unlock.screen.form.length(LoginField::Password), 0);
        assert!(matches!(
            unlock.screen.form.problem(),
            Some(LoginProblem::TooManyAttempts)
        ));
        let _ = unlock.handle_event_at(key(30), 5_000, |_, _| Ok::<(), ()>(()));
        assert!(matches!(
            unlock.handle_event_at(
                key(libnagi::INPUT_KEY_ENTER),
                5_000,
                |_, _| Ok::<(), ()>(())
            ),
            LinuxRegistrationOutcome::Submitted(Ok(()))
        ));
    }
}

#[cfg(target_os = "linux")]
pub(crate) struct LinuxOwnerRegistration<Save> {
    screen: LoginScreen,
    save: Option<Save>,
    locale: Locale,
    reenter_input: bool,
}

#[cfg(target_os = "linux")]
pub(crate) enum LinuxRegistrationOutcome<E> {
    Ignored,
    Redraw,
    CredentialUnavailable,
    Submitted(Result<(), E>),
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) enum LinuxRegistrationError<E> {
    Identity(E),
    Save(nagi_linux_account_verifier::OwnerAccountSaveError),
    RegistrationSave(nagi_linux_account_verifier::OwnerRegistrationSaveError),
}

/// Use the account verifier retained by PID 1 from the selected Data volume.
/// The C1 owner receives only the name and issues the canonical binding after
/// the user submits the form.
#[cfg(target_os = "linux")]
pub(crate) fn selected_data_owner_registration<'owner, E>(
    verifier: &'owner nagi_linux_account_verifier::LinuxAccountVerifier,
    locale: Locale,
    provision: impl FnOnce(&[u8]) -> Result<nagi_linux_account_verifier::OwnerAccountBinding, E>
        + 'owner,
) -> Result<
    LinuxOwnerRegistration<
        impl FnOnce(AccountRecord, Locale) -> Result<(), LinuxRegistrationError<E>> + 'owner,
    >,
    LinuxRegistrationError<E>,
> {
    verifier
        .require_unprovisioned_private_directory()
        .map_err(LinuxRegistrationError::Save)?;
    Ok(LinuxOwnerRegistration::new(
        locale,
        move |record, selected_locale| {
            verifier
                .require_unprovisioned_private_directory()
                .map_err(LinuxRegistrationError::Save)?;
            finish_owner_registration(
                record,
                selected_locale,
                provision,
                |binding, record, locale| {
                    verifier
                        .publish_first_owner_with_locale(binding, record, locale.code())
                        .map_err(LinuxRegistrationError::RegistrationSave)
                },
            )
        },
    ))
}

#[cfg(target_os = "linux")]
fn finish_owner_registration<E>(
    record: AccountRecord,
    locale: Locale,
    provision: impl FnOnce(&[u8]) -> Result<nagi_linux_account_verifier::OwnerAccountBinding, E>,
    publish: impl FnOnce(
        nagi_linux_account_verifier::OwnerAccountBinding,
        AccountRecord,
        Locale,
    ) -> Result<(), LinuxRegistrationError<E>>,
) -> Result<(), LinuxRegistrationError<E>> {
    let binding = provision(record.name()).map_err(LinuxRegistrationError::Identity)?;
    publish(binding, record, locale)
}

#[cfg(target_os = "linux")]
impl<Save, E> LinuxOwnerRegistration<Save>
where
    Save: FnOnce(AccountRecord, Locale) -> Result<(), E>,
{
    pub(crate) fn new(locale: Locale, save: Save) -> Self {
        let mut screen = LoginScreen::new(LoginStart::Create);
        screen.focus_language(locale);
        Self {
            screen,
            save: Some(save),
            locale,
            reenter_input: false,
        }
    }

    pub(crate) fn render(&self, painter: &mut Painter<'_>) {
        self.screen.render(painter, self.locale);
        if self.reenter_input {
            painter.text(
                PANEL.x + 20,
                PANEL.y + PANEL.height - 12,
                nagi_localization::text(self.locale, "login.error.input_lost").as_bytes(),
                color(THEME, ColorRole::Danger).to_pixel(),
            );
        }
    }

    #[cfg(not(linux_dev_preview_smoke))]
    pub(crate) fn reset_after_input_loss(&mut self) {
        self.screen.form.clear_secrets();
        self.screen.form = LoginForm::create();
        self.screen.focus_language(self.locale);
        self.reenter_input = true;
    }

    #[cfg(not(linux_dev_preview_smoke))]
    pub(crate) fn language_selection_pending(&self) -> bool {
        self.screen.language.is_some()
    }

    pub(crate) fn handle_event(&mut self, event: InputEvent) -> LinuxRegistrationOutcome<E> {
        if self.save.is_none() {
            return LinuxRegistrationOutcome::Ignored;
        }
        match self.screen.handle_screen_event(event) {
            ScreenAction::Ignored | ScreenAction::Unlock => LinuxRegistrationOutcome::Ignored,
            ScreenAction::Changed => {
                self.reenter_input = false;
                LinuxRegistrationOutcome::Redraw
            }
            ScreenAction::LanguageChosen(locale) => {
                self.locale = locale;
                self.reenter_input = false;
                LinuxRegistrationOutcome::Redraw
            }
            ScreenAction::Create => {
                let record = self.screen.derive_account_record();
                self.screen.form.clear_secrets();
                let Some(record) = record else {
                    return LinuxRegistrationOutcome::CredentialUnavailable;
                };
                // Persistence may have reached storage before an error was
                // returned. Never resubmit from the same screen.
                let save = self
                    .save
                    .take()
                    .expect("the input path requires a save owner");
                LinuxRegistrationOutcome::Submitted(save(record, self.locale))
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl<Save> Drop for LinuxOwnerRegistration<Save> {
    fn drop(&mut self) {
        self.screen.form.clear_secrets();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_registration_tests {
    use super::*;

    #[test]
    fn submits_a_derived_record_once_and_clears_password_fields() {
        let mut screen =
            LinuxOwnerRegistration::new(Locale::EnUs, |record: AccountRecord, locale| {
                assert_eq!(record.name(), b"a");
                assert!(record.credential.verify(b"aaaa"));
                assert_eq!(locale, Locale::EnUs);
                Err(())
            });
        let key = |code| InputEvent {
            event_type: libnagi::INPUT_EVENT_KEY,
            code,
            value: 1,
        };
        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_ENTER)),
            LinuxRegistrationOutcome::Redraw
        ));
        for code in [
            30, // account name
            libnagi::INPUT_KEY_TAB,
            30,
            30,
            30,
            30, // password
            libnagi::INPUT_KEY_TAB,
            30,
            30,
            30,
            30, // confirmation
        ] {
            assert!(matches!(
                screen.handle_event(key(code)),
                LinuxRegistrationOutcome::Redraw
            ));
        }
        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_ENTER)),
            LinuxRegistrationOutcome::Submitted(Err(()))
        ));
        assert_eq!(screen.screen.form.length(LoginField::Password), 0);
        assert_eq!(screen.screen.form.length(LoginField::Confirm), 0);
        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_ENTER)),
            LinuxRegistrationOutcome::Ignored
        ));
    }

    #[test]
    fn selected_locale_reaches_registration_save_only_after_valid_submit() {
        use std::cell::Cell;

        let saved_locale = Cell::new(None);
        let mut screen =
            LinuxOwnerRegistration::new(Locale::EnUs, |record: AccountRecord, locale| {
                assert_eq!(record.name(), b"a");
                assert!(record.credential.verify(b"aaaa"));
                saved_locale.set(Some(locale));
                Ok::<_, ()>(())
            });
        let key = |code| InputEvent {
            event_type: libnagi::INPUT_EVENT_KEY,
            code,
            value: 1,
        };

        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_DOWN)),
            LinuxRegistrationOutcome::Redraw
        ));
        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_ENTER)),
            LinuxRegistrationOutcome::Redraw
        ));
        assert_eq!(saved_locale.get(), None);
        for code in [
            30,
            libnagi::INPUT_KEY_TAB,
            30,
            30,
            30,
            30,
            libnagi::INPUT_KEY_TAB,
            30,
            30,
            30,
            30,
        ] {
            assert!(matches!(
                screen.handle_event(key(code)),
                LinuxRegistrationOutcome::Redraw
            ));
        }
        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_ENTER)),
            LinuxRegistrationOutcome::Submitted(Ok(()))
        ));
        assert_eq!(saved_locale.get(), Some(Locale::JaJp));
    }

    #[test]
    fn selected_locale_is_not_submitted_for_an_invalid_account() {
        use std::cell::Cell;

        let saves = Cell::new(0);
        let mut screen =
            LinuxOwnerRegistration::new(Locale::EnUs, |_: AccountRecord, _: Locale| {
                saves.set(saves.get() + 1);
                Ok::<_, ()>(())
            });
        let key = |code| InputEvent {
            event_type: libnagi::INPUT_EVENT_KEY,
            code,
            value: 1,
        };

        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_DOWN)),
            LinuxRegistrationOutcome::Redraw
        ));
        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_ENTER)),
            LinuxRegistrationOutcome::Redraw
        ));
        for code in [
            30,
            libnagi::INPUT_KEY_TAB,
            30,
            30,
            30,
            30,
            libnagi::INPUT_KEY_TAB,
            30,
            30,
            30,
            48,
        ] {
            assert!(matches!(
                screen.handle_event(key(code)),
                LinuxRegistrationOutcome::Redraw
            ));
        }
        assert!(matches!(
            screen.handle_event(key(libnagi::INPUT_KEY_ENTER)),
            LinuxRegistrationOutcome::Redraw
        ));
        assert_eq!(
            screen.screen.form.problem(),
            Some(LoginProblem::PasswordMismatch)
        );
        assert_eq!(screen.screen.form.length(LoginField::Password), 0);
        assert_eq!(screen.screen.form.length(LoginField::Confirm), 0);
        assert_eq!(saves.get(), 0);
        assert_eq!(screen.locale, Locale::JaJp);
    }

    #[test]
    fn c1_c3_binding_precedes_locale_and_account_publication() {
        use std::cell::RefCell;

        let events = RefCell::new(Vec::new());
        let credential =
            Credential::derive(b"aaaa", [0x41; SALT_BYTES], DEFAULT_ITERATIONS).unwrap();
        let record = AccountRecord::new(b"a", credential).unwrap();
        let binding = || nagi_linux_account_verifier::OwnerAccountBinding {
            account_id: std::num::NonZeroU64::new(11).unwrap(),
            user_id: std::num::NonZeroU64::new(29).unwrap(),
            profile_id: "profile_owner".into(),
            principal_id: serde_json::from_str(r#""user:canonical-owner""#).unwrap(),
        };
        finish_owner_registration(
            record,
            Locale::JaJp,
            |_| {
                events.borrow_mut().push("c1-c3-binding-receipt");
                Ok::<_, ()>(binding())
            },
            |_, _, locale| {
                assert_eq!(locale, Locale::JaJp);
                events.borrow_mut().push("locale-store");
                events.borrow_mut().push("account-publish");
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(
            events.into_inner(),
            ["c1-c3-binding-receipt", "locale-store", "account-publish"]
        );
    }

    #[test]
    fn c1_provision_failure_skips_locale_and_account_publication() {
        use std::cell::Cell;

        let credential =
            Credential::derive(b"aaaa", [0x42; SALT_BYTES], DEFAULT_ITERATIONS).unwrap();
        let record = AccountRecord::new(b"a", credential).unwrap();
        let saved = Cell::new(false);

        assert!(matches!(
            finish_owner_registration(
                record,
                Locale::JaJp,
                |_| Err::<nagi_linux_account_verifier::OwnerAccountBinding, _>("provision"),
                |_, _, _| {
                    saved.set(true);
                    Ok(())
                },
            ),
            Err(LinuxRegistrationError::Identity("provision"))
        ));
        assert!(!saved.get());
    }
}

fn say_number(prefix: &[u8], value: u64) {
    let mut digits = [0u8; 20];
    let mut length = 0;
    let mut remaining = value;
    loop {
        digits[length] = b'0' + (remaining % 10) as u8;
        length += 1;
        remaining /= 10;
        if remaining == 0 {
            break;
        }
    }
    digits[..length].reverse();
    libnagi::console_write(prefix);
    libnagi::console_write(&digits[..length]);
    libnagi::console_write(b"\r\n");
}

/// The persisted failure count. A missing file is zero; an unreadable or
/// corrupt one fails closed to the free-attempt limit (one wait).
fn load_failures(volume: &mut UserDataVolume) -> u32 {
    let handle = match volume.open_path(THROTTLE_PATH) {
        Ok(handle) => handle,
        Err(StorageError::NotFound) => return 0,
        Err(_) => return FREE_ATTEMPTS,
    };
    let mut bytes = [0; MAX_SMALL_FILE_SIZE];
    match volume.read(handle, &mut bytes) {
        Ok(8) => decode_login_failures(&bytes[..8]).unwrap_or(FREE_ATTEMPTS),
        _ => FREE_ATTEMPTS,
    }
}

fn store_failures(volume: &mut UserDataVolume, failures: u32) -> bool {
    let handle = match volume.open_path(THROTTLE_PATH) {
        Ok(handle) => handle,
        Err(StorageError::NotFound) => match volume.create_path(THROTTLE_PATH) {
            Ok(handle) => handle,
            Err(_) => return false,
        },
        Err(_) => return false,
    };
    let bytes = encode_login_failures(failures);
    volume
        .write(handle, &bytes)
        .and_then(|()| volume.flush())
        .is_ok()
}

/// Read the owner account from User Data.
pub fn load(volume: &mut UserDataVolume) -> LoginStart {
    let handle = match volume.open_path(ACCOUNT_PATH) {
        Ok(handle) => handle,
        Err(StorageError::NotFound) => return LoginStart::Create,
        Err(_) => return LoginStart::Unavailable,
    };
    let mut bytes = [0; MAX_SMALL_FILE_SIZE];
    let Ok(length) = volume.read(handle, &mut bytes) else {
        return LoginStart::Unavailable;
    };
    match AccountRecord::decode(&bytes[..length]) {
        Ok(record) => LoginStart::Unlock(record),
        Err(
            AccountRecordError::Malformed
            | AccountRecordError::Checksum
            | AccountRecordError::InvalidName,
        ) => LoginStart::Unavailable,
    }
}

fn persist(volume: &mut UserDataVolume, record: &AccountRecord) -> bool {
    const _: () = assert!(ACCOUNT_RECORD_BYTES <= MAX_SMALL_FILE_SIZE);
    let handle = match volume.open_path(ACCOUNT_PATH) {
        Ok(handle) => handle,
        Err(StorageError::NotFound) => match volume.create_path(ACCOUNT_PATH) {
            Ok(handle) => handle,
            Err(_) => return false,
        },
        Err(_) => return false,
    };
    volume
        .write(handle, &record.encode())
        .and_then(|()| volume.flush())
        .is_ok()
}

/// Replace the stored owner record without a window in which it is missing
/// or half-written: write `owner-account-next`, flush, then swap it in with
/// `Vfs::replace`, which updates the directory in one block write (ADR 0066).
fn persist_replacing(volume: &mut UserDataVolume, record: &AccountRecord) -> bool {
    let handle = match volume.open_path(ACCOUNT_NEXT_PATH) {
        Ok(handle) => handle,
        Err(StorageError::NotFound) => match volume.create_path(ACCOUNT_NEXT_PATH) {
            Ok(handle) => handle,
            Err(_) => return false,
        },
        Err(_) => return false,
    };
    if volume
        .write(handle, &record.encode())
        .and_then(|()| volume.flush())
        .is_err()
    {
        return false;
    }
    volume
        .replace(ACCOUNT_NEXT_PATH, ACCOUNT_PATH)
        .and_then(|_| volume.flush())
        .is_ok()
}

pub enum ChangeOutcome {
    Ignored,
    Changed,
    /// Escape closed the form without changing the password.
    Cancelled,
    /// The new credential was atomically saved.
    PasswordChanged,
}

/// The modal "change password" screen, opened from Settings by a signed-in
/// owner (ADR 0066). The current password is checked against the stored
/// credential before anything is written, and wrong attempts count toward
/// the same persisted throttle as the lock screen (ADR 0064).
pub struct PasswordChangeScreen {
    form: PasswordChangeForm,
    account: AccountRecord,
    throttle: LoginThrottle,
}

impl PasswordChangeScreen {
    /// Open the form for the stored owner. `None` when the account record
    /// cannot be read, so nothing is offered to change.
    pub fn open(volume: &mut UserDataVolume) -> Option<Self> {
        let LoginStart::Unlock(account) = load(volume) else {
            return None;
        };
        let failures = load_failures(volume);
        Some(Self {
            form: PasswordChangeForm::new(),
            account,
            throttle: LoginThrottle::resume(failures, now_ms()),
        })
    }

    pub fn render(&self, painter: &mut Painter<'_>, locale: Locale) {
        let text = color(THEME, ColorRole::TextPrimary).to_pixel();
        let border = color(THEME, ColorRole::BorderStrong).to_pixel();
        let focus = color(THEME, ColorRole::Focus).to_pixel();
        painter.fill(PANEL, color(THEME, ColorRole::Surface).to_pixel());
        painter.frame(PANEL, border);
        painter.fill(
            Rect::new(PANEL.x + 1, PANEL.y + 1, PANEL.width - 2, 16),
            color(THEME, ColorRole::Accent).to_pixel(),
        );
        painter.text(
            PANEL.x + 8,
            PANEL.y + 5,
            nagi_localization::text(locale, "settings.password.title").as_bytes(),
            color(THEME, ColorRole::TextOnAccent).to_pixel(),
        );
        let fields = [
            (ChangeField::Current, "settings.password.current"),
            (ChangeField::New, "settings.password.new"),
            (ChangeField::Confirm, "login.confirm"),
        ];
        let mut y = PANEL.y + 22;
        for (field, label) in fields {
            painter.text(
                PANEL.x + 20,
                y,
                nagi_localization::text(locale, label).as_bytes(),
                text,
            );
            let rect = Rect::new(PANEL.x + 20, y + 9, FIELD_WIDTH, FIELD_HEIGHT);
            painter.fill(rect, color(THEME, ColorRole::SurfaceRaised).to_pixel());
            painter.frame(
                rect,
                if self.form.focus() == field {
                    focus
                } else {
                    border
                },
            );
            let length = self.form.length(field).min(26);
            painter.text(rect.x + 4, rect.y + 5, &[b'*'; 26][..length], text);
            y += 30;
        }
        if let Some(problem) = self.form.problem() {
            let key = match problem {
                ChangeProblem::WrongCurrent => "login.error.wrong",
                ChangeProblem::PasswordTooShort => "login.error.short",
                ChangeProblem::PasswordMismatch => "login.error.mismatch",
                ChangeProblem::SameAsCurrent => "settings.password.error.same",
                ChangeProblem::TooManyAttempts => "login.error.wait",
                ChangeProblem::NotSaved => "settings.password.error.save",
            };
            painter.text(
                PANEL.x + 20,
                PANEL.y + PANEL.height - 12,
                nagi_localization::text(locale, key).as_bytes(),
                color(THEME, ColorRole::Danger).to_pixel(),
            );
        }
    }

    pub fn handle_event(
        &mut self,
        event: InputEvent,
        volume: &mut UserDataVolume,
    ) -> ChangeOutcome {
        if event.event_type != libnagi::INPUT_EVENT_KEY {
            return ChangeOutcome::Ignored;
        }
        match self.form.handle_key(event.code, event.value != 0) {
            ChangeAction::Ignored => ChangeOutcome::Ignored,
            ChangeAction::Changed => ChangeOutcome::Changed,
            ChangeAction::Cancel => {
                libnagi::console_write(b"Nagi password change cancelled\r\n");
                ChangeOutcome::Cancelled
            }
            ChangeAction::Submit => self.submit(volume),
        }
    }

    fn submit(&mut self, volume: &mut UserDataVolume) -> ChangeOutcome {
        let now = now_ms();
        // While throttled the current password is not even checked.
        if !self.throttle.allows(now) {
            self.form.throttled();
            say_number(
                b"Nagi password change throttled remaining_ms=",
                self.throttle.remaining_ms(now),
            );
            return ChangeOutcome::Changed;
        }
        if !self.account.credential.verify(self.form.current()) {
            self.throttle.record_failure(now_ms());
            if !store_failures(volume, self.throttle.failures()) {
                libnagi::console_write(b"Nagi login throttle persistence FAIL\r\n");
            }
            self.form.reject_current();
            libnagi::console_write(b"Nagi password change REJECTED current\r\n");
            return ChangeOutcome::Changed;
        }
        self.throttle.record_success();
        if !store_failures(volume, 0) {
            libnagi::console_write(b"Nagi login throttle persistence FAIL\r\n");
        }
        let mut salt = [0; SALT_BYTES];
        let record = fill_password_salt(&mut salt)
            .then(|| Credential::derive(self.form.new_password(), salt, DEFAULT_ITERATIONS))
            .flatten()
            .and_then(|credential| AccountRecord::new(self.account.name(), credential).ok());
        let Some(record) = record else {
            self.form.not_saved();
            libnagi::console_write(b"Nagi password change FAIL credential\r\n");
            return ChangeOutcome::Changed;
        };
        if !persist_replacing(volume, &record) {
            self.form.not_saved();
            libnagi::console_write(b"Nagi password change FAIL storage\r\n");
            return ChangeOutcome::Changed;
        }
        self.form.clear_secrets();
        self.account = record;
        libnagi::console_write(b"Nagi password change PASS\r\n");
        ChangeOutcome::PasswordChanged
    }
}
