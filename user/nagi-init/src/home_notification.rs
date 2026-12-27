//! Desktop-owned notification presentation for one authenticated Home launch.

use crate::ui::{rgba, Painter, Rect};
use nagi_notification_core::{LifecycleState, NotificationError, NotificationUiView, Timestamp};

pub(crate) const STRIP_HEIGHT: u16 = 24;
const INSET: i32 = 4;

#[derive(Default)]
pub(crate) struct HomeNotification {
    view: Option<NotificationUiView>,
}

impl HomeNotification {
    /// The caller binds this source to the authenticated Desktop session for
    /// this Home launch. The source returns only its authorized UI projection.
    pub(crate) fn refresh(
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

    pub(crate) fn paint(&self, painter: &mut Painter<'_>, child_bottom: u16, width: u16) {
        let Some(view) = &self.view else {
            return;
        };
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
    }
}

fn fitting_line(text: &str, mut available: i32) -> &str {
    for (offset, character) in text.char_indices() {
        available -= crate::font::advance_for_char(character);
        if available < 0 || character.is_control() {
            return &text[..offset];
        }
    }
    text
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
        assert!(HomeNotification::default().view.is_none());
    }

    #[test]
    fn paints_only_the_desktop_strip_and_clips_to_complete_glyphs() {
        let mut slot = HomeNotification::default();
        assert!(slot.refresh(true, Timestamp(9), || Ok(Some(projected_notice()))));
        let width = libnagi::SURFACE_WIDTH as usize;
        let height = libnagi::SURFACE_HEIGHT as usize;
        let bottom = height - usize::from(STRIP_HEIGHT);
        let mut pixels = vec![1; width * height];
        slot.paint(&mut Painter::new(&mut pixels), bottom as u16, width as u16);
        assert!(pixels[..width * bottom].iter().all(|pixel| *pixel == 1));
        assert!(pixels[width * bottom..].iter().all(|pixel| *pixel != 1));
        assert!(pixels[width * bottom..].contains(&rgba(241, 244, 248)));
        assert!(pixels[width * bottom..].contains(&rgba(211, 221, 232)));
        let one = crate::font::advance_for_char('通');
        assert_eq!(fitting_line("通知", one), "通");
        assert_eq!(fitting_line("Saved\nNew line", 300), "Saved");
    }
}
