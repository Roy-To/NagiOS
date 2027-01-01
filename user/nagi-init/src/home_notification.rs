//! Desktop-owned notification presentation for one authenticated Home launch.

use crate::ui::{rgba, Painter, Rect};
use nagi_i18n::{LocaleContext, LocaleId};
use nagi_localization::Locale;
use nagi_notification_core::{
    LifecycleState, NotificationError, NotificationId, NotificationUiView, Timestamp,
};
use std::time::{Duration, Instant};

pub(crate) const STRIP_HEIGHT: u16 = 24;
const INSET: i32 = 4;
const REFRESH_INTERVAL: Duration = Duration::from_millis(250);

/// A source bound by the Desktop owner for the lifetime of the signed-in
/// session. Reads must return within the owner's normal input-loop deadline.
pub(crate) trait HomeNotificationSource {
    fn read_home_notification(
        &self,
        locale: &LocaleContext,
    ) -> Result<Option<NotificationUiView>, NotificationError>;
    fn monotonic_now(&self) -> Timestamp;
}

pub(crate) fn presentation_locale(locale: Locale) -> LocaleContext {
    let locale = LocaleId::parse(locale.code()).expect("supported Desktop locale");
    LocaleContext::new(locale.clone(), locale)
}

#[derive(Default)]
pub(crate) struct HomeNotification {
    view: Option<NotificationUiView>,
    next_read: Option<Instant>,
}

impl HomeNotification {
    /// Recheck authorization and dismissal periodically, even without a Home
    /// frame. Clear a timed-out projection locally between those reads.
    pub(crate) fn poll(
        &mut self,
        source: &dyn HomeNotificationSource,
        locale: &LocaleContext,
        now: Instant,
    ) -> bool {
        if self.next_read.is_some_and(|deadline| now < deadline) {
            return self.clear_expired(source.monotonic_now());
        }
        let result = source.read_home_notification(locale);
        self.next_read = Some(now + REFRESH_INTERVAL);
        self.refresh(true, source.monotonic_now(), || result)
    }

    /// The caller binds this source to the authenticated Desktop session for
    /// this Home launch. The source returns only its authorized UI projection.
    fn refresh(
        &mut self,
        session_live: bool,
        now: Timestamp,
        read: impl FnOnce() -> Result<Option<NotificationUiView>, NotificationError>,
    ) -> bool {
        let next = if session_live {
            read().ok().flatten().filter(|view| {
                view.lifecycle != LifecycleState::Dismissed
                    && view.expires_at.is_none_or(|deadline| now < deadline)
            })
        } else {
            None
        };
        if self.view == next {
            return false;
        }
        self.view = next;
        true
    }

    fn clear_expired(&mut self, now: Timestamp) -> bool {
        if self
            .view
            .as_ref()
            .is_some_and(|view| view.expires_at.is_some_and(|deadline| now >= deadline))
        {
            self.view = None;
            return true;
        }
        false
    }

    pub(crate) fn paint(
        &self,
        painter: &mut Painter<'_>,
        child_bottom: u16,
        width: u16,
        now: Timestamp,
    ) -> Option<NotificationId> {
        let view = self
            .view
            .as_ref()
            .filter(|view| view.expires_at.is_none_or(|deadline| now < deadline))?;
        let top = i32::from(child_bottom);
        let width = i32::from(width);
        painter.fill(
            Rect::new(0, top, width, i32::from(STRIP_HEIGHT)),
            rgba(28, 36, 46),
        );
        painter.text(
            INSET,
            top + 2,
            fitting_line(&view.title, width - 2 * INSET).as_bytes(),
            rgba(241, 244, 248),
        );
        painter.text(
            INSET,
            top + 13,
            fitting_line(&view.body, width - 2 * INSET).as_bytes(),
            rgba(211, 221, 232),
        );
        Some(view.id)
    }
}

fn fitting_line(text: &str, available: i32) -> &str {
    let first_line = text.split(char::is_control).next().unwrap_or_default();
    nagi_ui::text::fit_prefix_by_advance(first_line, available, crate::font::advance_for_char)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_notification_core::{NotificationId, Priority, ReadState, Severity, SourceKind};

    fn projected_notice() -> NotificationUiView {
        NotificationUiView {
            id: NotificationId::new([1; 16]).unwrap(),
            source_kind: SourceKind::Application,
            source_attribution: "Notes".into(),
            title: "通知".into(),
            body: "Saved".into(),
            priority: Priority::Normal,
            severity: Severity::Success,
            created_at: Timestamp(1),
            expires_at: Some(Timestamp(10)),
            read_state: ReadState::Unread,
            lifecycle: LifecycleState::Active,
            grouping_key: None,
            actions: vec![],
        }
    }

    #[test]
    fn refresh_clears_held_notice_on_expiry_refusal_and_session_end() {
        let mut slot = HomeNotification::default();
        let read = || Ok(Some(projected_notice()));
        assert!(slot.refresh(true, Timestamp(9), read));
        assert!(!slot.refresh(true, Timestamp(9), read));
        assert!(slot.refresh(true, Timestamp(10), read));
        assert!(slot.view.is_none());

        assert!(slot.refresh(true, Timestamp(9), read));
        assert!(slot.refresh(true, Timestamp(9), || Err(
            NotificationError::PermissionDenied
        )));
        assert!(slot.view.is_none());
        assert!(slot.refresh(true, Timestamp(9), read));
        assert!(slot.refresh(false, Timestamp(9), || panic!(
            "ended session must not read"
        )));
        assert!(slot.view.is_none());
    }

    #[test]
    fn refresh_clears_a_dismissed_projection_before_expiry() {
        let mut slot = HomeNotification::default();
        let active = projected_notice();
        assert!(slot.refresh(true, Timestamp(9), || Ok(Some(active.clone()))));

        let dismissed = NotificationUiView {
            lifecycle: LifecycleState::Dismissed,
            ..active
        };
        assert!(slot.refresh(true, Timestamp(9), || Ok(Some(dismissed.clone()))));
        assert!(slot.view.is_none());
        assert!(!slot.refresh(true, Timestamp(9), || Ok(Some(dismissed))));
    }

    #[test]
    fn paints_only_the_desktop_strip_and_clips_to_complete_glyphs() {
        let mut slot = HomeNotification::default();
        assert!(slot.refresh(true, Timestamp(9), || Ok(Some(projected_notice()))));
        let width = libnagi::SURFACE_WIDTH as usize;
        let height = libnagi::SURFACE_HEIGHT as usize;
        let bottom = height - usize::from(STRIP_HEIGHT);
        let mut pixels = vec![1; width * height];
        assert_eq!(
            slot.paint(
                &mut Painter::new(&mut pixels),
                bottom as u16,
                width as u16,
                Timestamp(9),
            ),
            Some(projected_notice().id)
        );
        assert!(pixels[..width * bottom].iter().all(|pixel| *pixel == 1));
        assert!(pixels[width * bottom..].iter().all(|pixel| *pixel != 1));
        assert!(pixels[width * bottom..].contains(&rgba(241, 244, 248)));
        assert!(pixels[width * bottom..].contains(&rgba(211, 221, 232)));
        let one = crate::font::advance_for_char('通');
        assert_eq!(fitting_line("通知", one), "通");
        assert_eq!(fitting_line("Saved\nNew line", 300), "Saved");
        let mut cleared = vec![1; width * height];
        assert_eq!(
            slot.paint(
                &mut Painter::new(&mut cleared),
                bottom as u16,
                width as u16,
                Timestamp(10),
            ),
            None
        );
        assert!(cleared.iter().all(|pixel| *pixel == 1));
    }

    struct PollSource {
        time: std::cell::Cell<Timestamp>,
        reads: std::cell::Cell<u8>,
        last_locale: std::cell::RefCell<Option<LocaleContext>>,
        readable: std::cell::Cell<bool>,
    }

    impl PollSource {
        fn new() -> Self {
            Self {
                time: std::cell::Cell::new(Timestamp(9)),
                reads: std::cell::Cell::new(0),
                last_locale: std::cell::RefCell::new(None),
                readable: std::cell::Cell::new(true),
            }
        }
    }

    impl HomeNotificationSource for PollSource {
        fn read_home_notification(
            &self,
            locale: &LocaleContext,
        ) -> Result<Option<NotificationUiView>, NotificationError> {
            self.reads.set(self.reads.get() + 1);
            self.last_locale.replace(Some(locale.clone()));
            if self.readable.get() {
                Ok(Some(projected_notice()))
            } else {
                Err(NotificationError::SourceRejected)
            }
        }

        fn monotonic_now(&self) -> Timestamp {
            self.time.get()
        }
    }

    #[test]
    fn revoked_notice_requests_one_repaint_at_the_next_owner_poll() {
        let source = PollSource::new();
        let mut notice = HomeNotification::default();
        let start = Instant::now();
        let locale = presentation_locale(Locale::EnUs);

        assert!(notice.poll(&source, &locale, start));
        assert!(notice.view.is_some());
        source.readable.set(false);

        let refresh = start + REFRESH_INTERVAL;
        assert!(!notice.poll(&source, &locale, refresh - Duration::from_millis(1)));
        assert_eq!(source.reads.get(), 1);
        assert!(notice.poll(&source, &locale, refresh));
        assert_eq!(source.reads.get(), 2);
        assert!(notice.view.is_none());

        assert!(!notice.poll(&source, &locale, refresh + REFRESH_INTERVAL));
        assert_eq!(source.reads.get(), 3);
        assert!(notice.view.is_none());
    }

    #[test]
    fn fitting_stops_at_the_first_control_or_glyph_that_does_not_fit() {
        let mixed = "A通知\tMore";
        let ascii = crate::font::advance_for_char('A');
        let japanese = crate::font::advance_for_char('通');
        assert_eq!(fitting_line(mixed, ascii - 1), "");
        assert_eq!(fitting_line(mixed, ascii + japanese), "A通");
        assert_eq!(fitting_line(mixed, i32::MAX), "A通知");
        assert_eq!(fitting_line("\nNo title", 100), "");
        assert_eq!(fitting_line("", 100), "");
    }

    #[test]
    fn expiry_requests_repaint_without_waiting_for_another_owner_read() {
        let source = PollSource::new();
        let mut notice = HomeNotification::default();
        let start = Instant::now();
        let english = presentation_locale(Locale::EnUs);
        assert!(notice.poll(&source, &english, start));
        assert_eq!(source.last_locale.borrow().as_ref(), Some(&english));
        assert_eq!(english.system_language.as_str(), "en-US");
        source.time.set(Timestamp(10));
        assert!(notice.poll(&source, &english, start + Duration::from_millis(1)));
        assert_eq!(source.reads.get(), 1);
        assert!(notice.view.is_none());
        assert!(!notice.poll(&source, &english, start + REFRESH_INTERVAL));
        assert_eq!(source.reads.get(), 2);

        let mut reopened = HomeNotification::default();
        source.time.set(Timestamp(9));
        let japanese = presentation_locale(Locale::JaJp);
        assert!(reopened.poll(&source, &japanese, start + REFRESH_INTERVAL));
        assert_eq!(source.last_locale.borrow().as_ref(), Some(&japanese));
        assert_eq!(japanese.system_language.as_str(), "ja-JP");
    }
}
