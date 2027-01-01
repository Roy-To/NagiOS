//! What the launch thread does for Home: checking an app, leaving Home alone
//! until it exited, and opening the chosen app afterwards.

use std::time::Instant;

use super::super::ApplicationChildState;
use super::choice::{Choice, Destination, ExitWait};

/// Answers Home's question, if there is one. `true` once a choice is held.
pub(crate) fn answer_question<App: Clone>(
    choice: &Choice<App>,
    check: impl FnOnce(&Destination) -> Option<App>,
) -> bool {
    if let Some((number, destination)) = choice.question() {
        choice.answer(number, check(&destination), Instant::now());
    }
    choice.is_held()
}

/// One turn of the launch thread. Home's question is answered before a frame is
/// drawn, and again after it, even if drawing failed, and before the keys are
/// sent. A question that arrives while a frame is drawn waits for that frame;
/// if this takes longer than the check may take, Home is told "refused" and can
/// ask again. `None` ends the turns: a choice is held, so Home gets no new frame
/// and no more keys, or `show_frame` returned `false`.
pub(crate) fn take_turn<App: Clone, Sent>(
    choice: &Choice<App>,
    mut check: impl FnMut(&Destination) -> Option<App>,
    show_frame: impl FnOnce() -> bool,
    send_keys: impl FnOnce() -> Sent,
) -> Option<Sent> {
    if answer_question(choice, &mut check) {
        return None;
    }
    let shown = show_frame();
    let held = answer_question(choice, check);
    (shown && !held).then(send_keys)
}

/// Leaves Home alone after a choice was held, and says whether it exited by
/// itself in time. `false` means that nothing will be opened: no choice was
/// held, or it was dropped. The usual cleanup follows in both cases.
///
/// The system does not say when Home exited, only that it has. So Home is in
/// time if it has exited when this thread first looks after the limit. A late
/// look must not cost the user the choice.
///
/// `live` covers the Session and the login. `idle` waits a moment and throws
/// the keys away; `false` means that the input failed.
pub(crate) fn wait_for_exit<App: Clone>(
    choice: &Choice<App>,
    mut live: impl FnMut() -> bool,
    mut child: impl FnMut() -> ApplicationChildState,
    mut idle: impl FnMut() -> bool,
) -> bool {
    while choice.is_held() {
        if !live() {
            break;
        }
        // Revalidation can take time. Timestamp the child lookup so there is
        // exactly one first look after the deadline.
        let looked_at = Instant::now();
        let exited = match child() {
            ApplicationChildState::Live => false,
            ApplicationChildState::Exited => true,
            ApplicationChildState::Unknown => break,
        };
        match choice.observe_exit(looked_at, exited) {
            ExitWait::Exited => return true,
            ExitWait::Ended => return false,
            ExitWait::Waiting => {}
        }
        if !idle() {
            break;
        }
    }
    choice.cancel();
    false
}

/// Opens `app` and then the app that was chosen in it, if any. An app opened
/// from Home never leads to another one.
pub(crate) fn open_in_turn<App, Error>(
    app: App,
    mut open: impl FnMut(App) -> Result<Option<App>, Error>,
) -> Result<(), Error> {
    if let Some(chosen) = open(app)? {
        open(chosen)?;
    }
    Ok(())
}
