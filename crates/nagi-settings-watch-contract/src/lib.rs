//! Provisional in-memory M11 change stream for a single resolved settings scope.
//! The caller owns access checks and feeds committed values into this stream.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::num::{NonZeroU64, NonZeroUsize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    EnUs,
    JaJp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelPreference {
    Automatic,
    Standard,
    Lite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub language: Language,
    pub notifications: bool,
    pub model: ModelPreference,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Update {
    Language(Language),
    Notifications(bool),
    Model(ModelPreference),
}

impl Update {
    fn apply(self, settings: &mut Settings) {
        match self {
            Self::Language(value) => settings.language = value,
            Self::Notifications(value) => settings.notifications = value,
            Self::Model(value) => settings.model = value,
        }
    }
}

/// Progress in one stream. A cursor carries no right to read the scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    stream: NonZeroU64,
    revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub cursor: Cursor,
    pub settings: Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub cursor: Cursor,
    pub update: Update,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Changes {
    Events(Vec<Change>),
    Resnapshot(Snapshot),
}

impl Snapshot {
    /// Apply a complete subscriber response. An invalid event sequence leaves
    /// both the old settings and the old cursor intact.
    pub fn apply_changes(&mut self, changes: Changes) -> bool {
        let mut next = *self;
        match changes {
            Changes::Resnapshot(snapshot) => next = snapshot,
            Changes::Events(events) => {
                for event in events {
                    if event.cursor.stream != next.cursor.stream
                        || Some(event.cursor.revision) != next.cursor.revision.checked_add(1)
                    {
                        return false;
                    }
                    event.update.apply(&mut next.settings);
                    next.cursor = event.cursor;
                }
            }
        }
        *self = next;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevisionExhausted;

pub struct SettingsWatch {
    current: Snapshot,
    history_limit: NonZeroUsize,
    history: VecDeque<Change>,
}

impl SettingsWatch {
    /// The owner supplies a distinct stream ID for each scope and incarnation.
    pub fn new(stream: NonZeroU64, history_limit: NonZeroUsize, initial: Settings) -> Self {
        Self {
            current: Snapshot {
                cursor: Cursor {
                    stream,
                    revision: 0,
                },
                settings: initial,
            },
            history_limit,
            history: VecDeque::new(),
        }
    }

    /// Start a subscription at an atomic snapshot of settings and revision.
    pub fn snapshot(&self) -> Snapshot {
        self.current
    }

    /// Publish a fresh snapshot when intervening committed values are unavailable.
    /// Previous cursors must resnapshot even when the final values are unchanged.
    pub fn replace_after_gap(&mut self, settings: Settings) -> Result<(), RevisionExhausted> {
        let mut cursor = self.current.cursor;
        cursor.revision = cursor.revision.checked_add(1).ok_or(RevisionExhausted)?;
        self.current = Snapshot { cursor, settings };
        self.history.clear();
        Ok(())
    }

    /// Record a committed update. Equal values do not move the revision.
    pub fn apply(&mut self, update: Update) -> Result<Option<Change>, RevisionExhausted> {
        let mut settings = self.current.settings;
        update.apply(&mut settings);
        if settings == self.current.settings {
            return Ok(None);
        }
        let mut cursor = self.current.cursor;
        cursor.revision = cursor.revision.checked_add(1).ok_or(RevisionExhausted)?;
        self.current = Snapshot { cursor, settings };
        let change = Change { cursor, update };
        if self.history.len() == self.history_limit.get() {
            self.history.pop_front();
        }
        self.history.push_back(change);
        Ok(Some(change))
    }

    /// Replay retained changes after the last applied cursor. A gap, future
    /// cursor, or different stream requires the subscriber to replace its view.
    ///
    /// Advance a local cursor only after applying the corresponding change.
    /// On a resnapshot, replace both the values and cursor at the same time.
    ///
    /// ```
    /// use nagi_settings_watch_contract::{
    ///     Changes, Language, ModelPreference, Settings, SettingsWatch, Update,
    /// };
    /// use std::num::{NonZeroU64, NonZeroUsize};
    ///
    /// let initial = Settings {
    ///     language: Language::EnUs,
    ///     notifications: true,
    ///     model: ModelPreference::Automatic,
    /// };
    /// let mut watch = SettingsWatch::new(NonZeroU64::MIN, NonZeroUsize::MIN, initial);
    /// let mut subscriber = watch.snapshot();
    /// watch.apply(Update::Notifications(false)).unwrap();
    /// watch.apply(Update::Language(Language::JaJp)).unwrap();
    ///
    /// let Changes::Resnapshot(replacement) = watch.changes_since(subscriber.cursor) else {
    ///     panic!("the first update fell out of retained history");
    /// };
    /// subscriber = replacement;
    /// watch.apply(Update::Model(ModelPreference::Lite)).unwrap();
    ///
    /// let Changes::Events(events) = watch.changes_since(subscriber.cursor) else {
    ///     panic!("the new model preference is still retained");
    /// };
    /// assert_eq!(events.len(), 1);
    /// assert_eq!(events[0].update, Update::Model(ModelPreference::Lite));
    /// // The subscriber applies the update before remembering its cursor.
    /// subscriber.settings.model = ModelPreference::Lite;
    /// subscriber.cursor = events[0].cursor;
    /// assert_eq!(subscriber, watch.snapshot());
    /// ```
    pub fn changes_since(&self, cursor: Cursor) -> Changes {
        let current = self.current.cursor;
        let oldest = self
            .history
            .front()
            .map_or(current.revision, |change| change.cursor.revision - 1);
        if cursor.stream != current.stream
            || !(oldest..=current.revision).contains(&cursor.revision)
        {
            return Changes::Resnapshot(self.current);
        }
        // Every effective revision has one event, so this offset is at most
        // the length of the retained deque even when revision numbers are large.
        let start = usize::try_from(cursor.revision - oldest)
            .expect("replay offset fits within the retained history");
        Changes::Events(self.history.range(start..).copied().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribers_apply_each_committed_change_once_and_replace_on_a_new_stream() {
        let initial = Settings {
            language: Language::EnUs,
            notifications: false,
            model: ModelPreference::Automatic,
        };
        let mut watch = SettingsWatch::new(NonZeroU64::MIN, NonZeroUsize::new(3).unwrap(), initial);
        let mut view = watch.snapshot();
        for update in [
            Update::Language(Language::JaJp),
            Update::Notifications(true),
            Update::Model(ModelPreference::Lite),
        ] {
            let before = view;
            let change = watch.apply(update).unwrap().unwrap();
            assert!(view.apply_changes(watch.changes_since(view.cursor)));
            assert_eq!(view, watch.snapshot());
            assert!(!view.apply_changes(Changes::Events(vec![change])));
            assert_eq!(view, watch.snapshot());
            let mut observer = before;
            assert!(!observer.apply_changes(Changes::Events(vec![change, change])));
            assert_eq!(observer, before);
        }

        let restarted = SettingsWatch::new(NonZeroU64::new(2).unwrap(), NonZeroUsize::MIN, initial);
        assert!(view.apply_changes(restarted.changes_since(view.cursor)));
        assert_eq!(view, restarted.snapshot());
    }

    #[test]
    fn a_cursor_ahead_of_the_current_revision_replaces_the_view() {
        let mut watch = SettingsWatch::new(
            NonZeroU64::MIN,
            NonZeroUsize::MIN,
            Settings {
                language: Language::EnUs,
                notifications: true,
                model: ModelPreference::Automatic,
            },
        );
        let initial = watch.snapshot();
        let update = watch.apply(Update::Notifications(false)).unwrap().unwrap();
        let current = watch.snapshot();
        let ahead = Cursor {
            revision: current.cursor.revision + 1,
            ..current.cursor
        };

        assert_eq!(watch.changes_since(ahead), Changes::Resnapshot(current));
        assert_eq!(
            watch.changes_since(initial.cursor),
            Changes::Events(vec![update])
        );
        assert_eq!(watch.snapshot(), current);
    }

    #[test]
    fn replay_reconstructs_the_same_committed_snapshot_after_interleaved_updates() {
        let mut watch = SettingsWatch::new(
            NonZeroU64::MIN,
            NonZeroUsize::new(3).unwrap(),
            Settings {
                language: Language::EnUs,
                notifications: true,
                model: ModelPreference::Automatic,
            },
        );
        watch.apply(Update::Language(Language::JaJp)).unwrap();
        let mut subscriber = watch.snapshot();
        watch.apply(Update::Model(ModelPreference::Lite)).unwrap();
        watch.apply(Update::Language(Language::EnUs)).unwrap();
        assert_eq!(watch.apply(Update::Language(Language::EnUs)), Ok(None));
        watch.apply(Update::Notifications(false)).unwrap();

        let Changes::Events(changes) = watch.changes_since(subscriber.cursor) else {
            panic!("all three committed updates are still retained");
        };
        assert_eq!(changes.len(), 3);
        for change in changes {
            assert_eq!(change.cursor.revision, subscriber.cursor.revision + 1);
            change.update.apply(&mut subscriber.settings);
            subscriber.cursor = change.cursor;
        }
        assert_eq!(subscriber, watch.snapshot());
        assert_eq!(
            watch.changes_since(subscriber.cursor),
            Changes::Events(vec![])
        );
    }

    #[test]
    fn exhausted_revision_preserves_the_snapshot_and_wrapped_replay_suffix() {
        let mut watch = SettingsWatch::new(
            NonZeroU64::MIN,
            NonZeroUsize::new(3).unwrap(),
            Settings {
                language: Language::EnUs,
                notifications: true,
                model: ModelPreference::Automatic,
            },
        );
        watch.current.cursor.revision = u64::MAX - 5;
        let updates = [
            Update::Notifications(false),
            Update::Language(Language::JaJp),
            Update::Model(ModelPreference::Standard),
            Update::Notifications(true),
            Update::Model(ModelPreference::Lite),
        ];
        let events = updates.map(|update| watch.apply(update).unwrap().unwrap());
        let final_snapshot = watch.snapshot();
        assert_eq!(final_snapshot.cursor.revision, u64::MAX);
        assert_eq!(final_snapshot.settings.model, ModelPreference::Lite);

        assert_eq!(
            watch.apply(Update::Notifications(false)),
            Err(RevisionExhausted)
        );
        assert_eq!(watch.apply(updates[4]), Ok(None));
        assert_eq!(watch.snapshot(), final_snapshot);
        assert_eq!(
            watch.changes_since(events[0].cursor),
            Changes::Resnapshot(final_snapshot)
        );
        assert_eq!(
            watch.changes_since(events[1].cursor),
            Changes::Events(events[2..].to_vec())
        );
        assert_eq!(
            watch.changes_since(events[3].cursor),
            Changes::Events(vec![events[4]])
        );
        assert_eq!(
            watch.changes_since(events[4].cursor),
            Changes::Events(vec![])
        );
    }
}
