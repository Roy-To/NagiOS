//! What the launch thread does for Home: checking an app, leaving Home alone
//! until it exited, and opening the chosen app afterwards.

use std::time::Instant;

use super::super::ApplicationChildState;
use super::choice::Choice;

/// Answers Home's question, if there is one. `true` once a choice is held.
pub(crate) fn answer_question<App: Copy>(
    choice: &Choice<App>,
    check: impl FnOnce(&str) -> Option<App>,
) -> bool {
    if let Some((number, id)) = choice.question() {
        choice.answer(number, check(&id), Instant::now());
    }
    choice.is_held()
}

/// Answers Home's question and only then sends the keys, so that a full key queue
/// cannot delay the answer. `None` once a choice is held: no more keys are sent.
pub(crate) fn answer_before_keys<App: Copy, Sent>(
    choice: &Choice<App>,
    check: impl FnOnce(&str) -> Option<App>,
    send_keys: impl FnOnce() -> Sent,
) -> Option<Sent> {
    (!answer_question(choice, check)).then(send_keys)
}

/// Leaves Home alone after a choice was held, and says when it exited by
/// itself. `None` means that nothing will be opened: no choice was held, or it
/// was dropped. The usual cleanup follows in both cases.
///
/// `live` covers the Session and the login. `idle` waits a moment and throws
/// the keys away; `false` means that the input failed.
pub(crate) fn wait_for_exit<App: Copy>(
    choice: &Choice<App>,
    mut live: impl FnMut() -> bool,
    mut child: impl FnMut() -> ApplicationChildState,
    mut idle: impl FnMut() -> bool,
) -> Option<Instant> {
    let mut exited = None;
    while choice.lets_home_exit(Instant::now()) {
        if !live() {
            break;
        }
        match child() {
            ApplicationChildState::Live => {}
            ApplicationChildState::Exited => {
                let exited = *exited.get_or_insert_with(Instant::now);
                // Home can be faster than the thread that answered it.
                if !choice.is_unsettled() {
                    return Some(exited);
                }
            }
            ApplicationChildState::Unknown => break,
        }
        if !idle() {
            break;
        }
    }
    choice.cancel();
    None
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
