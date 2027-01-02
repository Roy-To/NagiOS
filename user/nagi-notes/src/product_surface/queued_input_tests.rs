//! Keys that arrive faster than the screen is drawn. Drawing once for every
//! character holds up the keys behind it until the system drops them.

use super::layout_tests::{note, open, press, show, LOCALES};
use super::{
    drive_surface, run_product_surface_session_with_store, run_surface_session, NotesProductView,
    INPUT_KEY_BACKSPACE, INPUT_KEY_HOME, INPUT_KEY_LEFT_SHIFT, MAX_BODY_INPUT_BYTES,
    MAX_KEYS_PER_FRAME,
};
use crate::owner_channel::{dispatch, read_request, write_reply, OwnerChannelNoteStore, Request};
use crate::{surface::PRODUCT_NOTES_APP_ID, InMemoryNoteStore, NoteStore, ObjectId};
use nagi_abi::{INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_ESCAPE, INPUT_KEY_TAB, INPUT_KEY_UP};
use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceClientConfig, SurfaceInputEvent, SurfaceInputKind,
    SurfaceOwnerBinding, SurfaceReady, SurfaceServer,
};
use std::{
    os::unix::net::UnixStream,
    sync::{mpsc, Arc},
    thread,
    time::Instant,
};

const KEY_A: u16 = 30;
const KEY_S: u16 = 31;

fn desktop(stream: UnixStream) -> SurfaceServer {
    let assignment = SurfaceReady {
        surface_id: 3,
        surface_generation: 7,
        max_width: 640,
        max_height: 480,
    };
    let owner = SurfaceOwnerBinding::new("notes-queued-input", 42, 9, 3, 7).unwrap();
    let config = SurfaceClientConfig {
        app_id: PRODUCT_NOTES_APP_ID,
        desktop_id: nagi_model::AppId::from_identifier(b"org.nagi.desktop"),
        correlation_id: assignment.correlation_id(),
    };
    let mut server = SurfaceServer::new(stream, owner, config, assignment).unwrap();
    server.initialize().unwrap();
    server.focus(1).unwrap();
    server
}

fn send(server: &mut SurfaceServer, code: u16, pressed: bool) {
    let key = SurfaceInputKind::Key { code, pressed };
    assert!(server
        .dispatch_input(InputSecurityMode::Ordinary, key)
        .unwrap());
}

/// The next whole frame, or none once Notes has closed.
fn frame(server: &mut SurfaceServer) -> Option<Vec<u8>> {
    loop {
        if server.receive_frame().ok()?? {
            return Some(server.presented_frame()?.pixels.to_vec());
        }
    }
}

/// Runs the product session. While Notes waits for its first frame of typed
/// text to be taken, the Desktop has already sent every other key.
#[test]
fn product_session_draws_a_burst_of_typing_in_a_few_frames() {
    const TYPED: usize = 20;
    for locale in LOCALES {
        let store = Arc::new(InMemoryNoteStore::new());
        store.commit(&note(1, Some("body")), 0).unwrap();
        let (app, stream) = UnixStream::pair().unwrap();
        let mut server = desktop_after_start(app, stream, locale, store.clone());
        frame(&mut server.0).unwrap();
        send(&mut server.0, INPUT_KEY_ENTER, true);
        frame(&mut server.0).unwrap();

        send(&mut server.0, INPUT_KEY_LEFT_SHIFT, true);
        for index in 0..TYPED {
            let code = if index % 2 == 0 { KEY_A } else { KEY_S };
            send(&mut server.0, code, true);
            send(&mut server.0, code, false);
        }
        send(&mut server.0, INPUT_KEY_LEFT_SHIFT, false);
        send(&mut server.0, INPUT_KEY_ENTER, true);
        send(&mut server.0, INPUT_KEY_ESCAPE, true);
        let mut frames = 0;
        while frame(&mut server.0).is_some() {
            frames += 1;
        }
        server.1.join().unwrap().unwrap();

        let saved = store.load(ObjectId(1)).unwrap().unwrap();
        assert_eq!(saved.title, format!("Title{}", "AS".repeat(TYPED / 2)));
        assert!(frames <= TYPED / 2, "{frames} frames for {TYPED} keys");
    }
}

#[test]
fn product_session_attempts_pending_save_when_surface_input_ends() {
    use std::time::Duration;

    let store = Arc::new(InMemoryNoteStore::new());
    let initial = store.commit(&note(1, Some("body")), 0).unwrap();
    let (client, owner) = owner_channel(store.clone());
    let (app, stream) = UnixStream::pair().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let (mut server, session) = desktop_with_paused_autosave(app, stream, client);
    frame(&mut server).unwrap();
    send(&mut server, INPUT_KEY_TAB, true);
    frame(&mut server).unwrap();
    send(&mut server, KEY_A, true);
    frame(&mut server).unwrap();
    assert_eq!(store.load(initial.id).unwrap(), Some(initial.clone()));

    server.revoke().unwrap();
    // Peer shutdown can race the client's cancellation of the same stream.
    // The persisted draft is the assertion, independent of that I/O result.
    let _surface_result = session.join().unwrap();
    owner.join().unwrap();
    assert_eq!(
        store.load_revision(initial.id, 1).unwrap(),
        Some(initial.clone())
    );
    let saved = store.load(initial.id).unwrap().unwrap();
    assert_eq!((saved.revision, saved.search_text().as_str()), (2, "bodya"));
}

#[test]
fn product_session_reports_unconfirmed_save_when_surface_input_ends() {
    use super::refusal_tests::FullStore;
    use std::{sync::atomic::AtomicBool, time::Duration};

    let inner = InMemoryNoteStore::new();
    let initial = inner.commit(&note(1, Some("body")), 0).unwrap();
    let store = Arc::new(FullStore {
        inner,
        full: AtomicBool::new(true),
    });
    let (client, owner) = owner_channel(store.clone());
    let (app, stream) = UnixStream::pair().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let (mut server, session) = desktop_with_paused_autosave(app, stream, client);
    frame(&mut server).unwrap();
    send(&mut server, INPUT_KEY_TAB, true);
    frame(&mut server).unwrap();
    send(&mut server, KEY_A, true);
    frame(&mut server).unwrap();

    server.revoke().unwrap();
    let result = session.join().unwrap();
    owner.join().unwrap();
    assert_eq!(
        result.unwrap_err().to_string(),
        "Notes closed with an unconfirmed save"
    );
    assert_eq!(store.load_revision(initial.id, 2).unwrap(), None);
    assert_eq!(store.load(initial.id).unwrap(), Some(initial));
}

#[test]
fn product_session_reports_an_unconfirmed_final_save_if_the_owner_reply_is_lost() {
    use std::time::Duration;

    let store = Arc::new(InMemoryNoteStore::new());
    let initial = store.commit(&note(1, Some("body")), 0).unwrap();
    let (client, mut peer) = UnixStream::pair().unwrap();
    let owner_store = store.clone();
    let owner = thread::spawn(move || {
        while let Ok(request) = read_request(&mut peer) {
            let save = matches!(request, Request::Commit { .. });
            let reply = dispatch(&*owner_store, request);
            if save {
                return;
            }
            write_reply(&mut peer, &reply).unwrap();
        }
    });
    let client = Arc::new(OwnerChannelNoteStore::new(client).unwrap());
    let (app, stream) = UnixStream::pair().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let (mut server, session) = desktop_with_paused_autosave(app, stream, client);
    frame(&mut server).unwrap();
    send(&mut server, INPUT_KEY_TAB, true);
    frame(&mut server).unwrap();
    send(&mut server, KEY_A, true);
    frame(&mut server).unwrap();
    assert_eq!(store.load(initial.id).unwrap(), Some(initial.clone()));

    server.revoke().unwrap();
    assert_eq!(
        session.join().unwrap().unwrap_err().to_string(),
        "Notes closed with an unconfirmed save"
    );
    owner.join().unwrap();
    assert_eq!(
        store.load_revision(initial.id, 1).unwrap(),
        Some(initial.clone())
    );
    let saved = store.load(initial.id).unwrap().unwrap();
    assert_eq!((saved.revision, saved.search_text().as_str()), (2, "bodya"));
    assert_eq!(store.load_revision(initial.id, 3).unwrap(), None);
}

fn owner_channel(
    store: Arc<impl NoteStore + 'static>,
) -> (Arc<OwnerChannelNoteStore>, thread::JoinHandle<()>) {
    let (client, mut peer) = UnixStream::pair().unwrap();
    let worker = thread::spawn(move || {
        while let Ok(request) = read_request(&mut peer) {
            write_reply(&mut peer, &dispatch(&*store, request)).unwrap();
        }
    });
    (
        Arc::new(OwnerChannelNoteStore::new(client).unwrap()),
        worker,
    )
}

type Session = thread::JoinHandle<std::io::Result<()>>;

fn desktop_after_start(
    app: UnixStream,
    stream: UnixStream,
    locale: crate::Locale,
    store: Arc<dyn NoteStore>,
) -> (SurfaceServer, Session) {
    // The assignment is written before Notes starts, as the launcher does.
    let starting = thread::spawn(move || desktop(stream));
    let session =
        thread::spawn(move || run_product_surface_session_with_store(app, locale, Some(store)));
    (starting.join().unwrap(), session)
}

// The test can stop between receiving the painted draft and revoking the
// surface. Hold the scheduler before the edit's deadline during that pause.
fn desktop_with_paused_autosave(
    app: UnixStream,
    stream: UnixStream,
    store: Arc<dyn NoteStore>,
) -> (SurfaceServer, Session) {
    let before_edit = Instant::now();
    let starting = thread::spawn(move || desktop(stream));
    let session = thread::spawn(move || {
        run_surface_session(app, LOCALES[0], Some(store), None, None, || before_edit)
    });
    (starting.join().unwrap(), session)
}

const SIZE: (u16, u16) = (240, 200);
/// F1 does nothing, but as it is no text the text before it is drawn first.
const UNUSED_KEY: u16 = 59;

/// Everything the next key can depend on, and the text in both fields.
fn state(view: &NotesProductView) -> impl PartialEq + std::fmt::Debug {
    (
        (view.title_draft.clone(), view.body_draft.clone()),
        (view.caret, view.caret_column, view.body_extent),
        (view.refusal, view.delete, view.discard_asked),
        // Without the time of the save, which is not the same twice.
        view.selected_document.as_ref().map(|note| {
            (
                note.id,
                note.revision,
                note.title.clone(),
                note.search_text(),
            )
        }),
        view.notes
            .iter()
            .map(|note| (note.id, note.revision))
            .collect::<Vec<_>>(),
    )
}

/// Gives the product loop keys that are all waiting already. Returns the text
/// that was being edited at each frame.
fn queued(view: &mut NotesProductView, codes: &[u16]) -> Vec<Option<String>> {
    let (sender, events) = mpsc::channel();
    for &code in codes.iter().chain(&[UNUSED_KEY]) {
        for pressed in [true, false] {
            let kind = SurfaceInputKind::Key { code, pressed };
            let event = SurfaceInputEvent {
                surface_id: 1,
                surface_generation: 1,
                focus_generation: 1,
                sequence: 1,
                kind,
            };
            sender
                .send(Ok(Some(super::received_input_without_context(event))))
                .unwrap();
        }
    }
    sender.send(Ok(None)).unwrap();
    let mut frames = Vec::new();
    let mut frame_id = 0;
    drive_surface(view, &events, Instant::now, |view| {
        frame_id += 1;
        show(view, SIZE);
        let body = view.body_draft.as_ref().map(|(_, text)| text.clone());
        frames.push(view.title_draft.clone().or(body));
        Ok(frame_id)
    })
    .unwrap();
    frames
}

/// Up and Down follow the lines as they were drawn, Escape answers a question
/// only once it was shown, and Enter saves: waiting must not change what they do.
#[test]
fn waiting_keys_do_what_they_do_one_at_a_time() {
    let words: Vec<u16> = (0..60)
        .map(|index| if index % 7 == 6 { 57 } else { KEY_A })
        .collect();
    let ends: [&[u16]; 7] = [
        &[INPUT_KEY_UP, KEY_S, INPUT_KEY_UP, KEY_S],
        &[INPUT_KEY_HOME, KEY_S, INPUT_KEY_DOWN, KEY_S],
        &[INPUT_KEY_BACKSPACE, INPUT_KEY_BACKSPACE, INPUT_KEY_UP],
        &[INPUT_KEY_ESCAPE, KEY_S],
        &[INPUT_KEY_ESCAPE, INPUT_KEY_ESCAPE],
        &[INPUT_KEY_ENTER, INPUT_KEY_TAB, KEY_S],
        &[INPUT_KEY_TAB, KEY_S, INPUT_KEY_ENTER],
    ];
    for locale in LOCALES {
        for field in [INPUT_KEY_ENTER, INPUT_KEY_TAB] {
            for end in ends {
                let codes = [&[field], &words[..], end].concat();
                let notes = [note(1, Some("body")), note(2, None)];
                let mut single = open(locale, &notes);
                show(&mut single, SIZE);
                for &code in codes.iter().chain(&[UNUSED_KEY]) {
                    press(&mut single, code);
                    show(&mut single, SIZE);
                }
                let mut waiting = open(locale, &notes);
                let frames = queued(&mut waiting, &codes);
                let context = format!("{locale:?} {field} {end:?}");
                assert!(frames.len() < words.len() / 2, "{context}: {frames:?}");
                assert_eq!(
                    format!("{:?}", state(&waiting)),
                    format!("{:?}", state(&single)),
                    "{context}"
                );
            }
        }
    }
}

/// Typing that never pauses still shows, and the last key always does.
#[test]
fn text_shows_while_more_of_it_is_waiting() {
    let mut view = open(LOCALES[0], &[note(1, Some(""))]);
    let typed = MAX_KEYS_PER_FRAME * 3 + 1;
    let frames = queued(
        &mut view,
        &[&[INPUT_KEY_TAB], &vec![KEY_A; typed][..]].concat(),
    );
    let lengths: Vec<_> = frames.iter().flatten().map(String::len).collect();
    let step = MAX_KEYS_PER_FRAME;
    assert_eq!(lengths, [0, step, step * 2, step * 3, typed]);
}

/// A field that is full says so, however fast the text came.
#[test]
fn a_burst_past_the_limit_is_refused_on_the_screen() {
    let mut view = open(LOCALES[1], &[note(1, Some(""))]);
    let codes = [&[INPUT_KEY_TAB], &vec![KEY_A; MAX_BODY_INPUT_BYTES + 1][..]].concat();
    let frames = queued(&mut view, &codes);
    let last = frames.last().unwrap().as_ref().unwrap();
    assert_eq!(last.len(), MAX_BODY_INPUT_BYTES);
    assert_eq!(view.refusal, Some(super::Refusal::Full));
}
