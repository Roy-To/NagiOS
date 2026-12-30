//! Desktop owns one set of Home search decisions for each live Session.

use std::sync::atomic::{AtomicBool, Ordering};

use nagi_home_owner_channel::SearchTarget;

#[derive(Default)]
pub(in super::super) struct SearchConsent {
    files: AtomicBool,
    notes: AtomicBool,
}

impl SearchConsent {
    pub(in super::super) fn allows(&self, target: SearchTarget) -> bool {
        self.decision(target).load(Ordering::Acquire)
    }

    pub(in super::super) fn set(&self, target: SearchTarget, allow: bool) {
        self.decision(target).store(allow, Ordering::Release);
    }

    fn decision(&self, target: SearchTarget) -> &AtomicBool {
        match target {
            SearchTarget::Files => &self.files,
            SearchTarget::Notes => &self.notes,
        }
    }
}
