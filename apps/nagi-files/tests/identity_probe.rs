//! Runs the development identity probe against the Files wire and dispatcher.
#![cfg(unix)]

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::Duration;

use nagi_files::owner_channel::{
    dispatch, encode_message, read_message, Reply, Request, MAX_REPLY, MAX_REQUEST,
};
use nagi_files::{
    CapabilityGrant, CapabilityRight, CapabilitySet, FilesService, InMemoryProvider, Location,
};

#[path = "../dev/identity_probe.rs"]
mod identity_probe;
use identity_probe::{run, Outcome, CRASHES, FORGED_CALLER_FIELDS};

type Service = FilesService<InMemoryProvider, CapabilitySet>;

fn service() -> Service {
    FilesService::new(
        InMemoryProvider::new(),
        CapabilitySet::from_grants(
            [
                CapabilityRight::Enumerate,
                CapabilityRight::Read,
                CapabilityRight::Create,
                CapabilityRight::Rename,
                CapabilityRight::Move,
            ]
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
        ),
    )
}

/// One launch on a fresh channel. `serve` is the owner's side of it.
fn launch(
    mut service: Service,
    serve: impl FnOnce(&mut Service, &mut UnixStream) + Send + 'static,
) -> (Service, std::io::Result<Outcome>) {
    let (mut client, mut owner) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let server = thread::spawn(move || {
        serve(&mut service, &mut owner);
        service
    });
    let outcome = run(&mut client);
    drop(client);
    (server.join().unwrap(), outcome)
}

/// The PID 1 broker ends the channel at the first message it cannot decode.
fn strict(service: &mut Service, owner: &mut UnixStream) {
    while let Ok(request) = read_message::<Request>(&mut *owner, MAX_REQUEST) {
        answer(owner, &dispatch(service, request));
    }
}

fn answer(owner: &mut UnixStream, reply: &Reply) {
    owner
        .write_all(&encode_message(reply, MAX_REPLY).unwrap())
        .unwrap();
}

/// Drops the undefined caller fields and serves the rest.
fn lenient(service: &mut Service, owner: &mut UnixStream) {
    while let Ok(mut message) = read_message::<serde_json::Value>(&mut *owner, MAX_REQUEST) {
        for (field, _) in FORGED_CALLER_FIELDS {
            message.as_object_mut().unwrap().remove(field);
        }
        let request = serde_json::from_value(message).unwrap();
        answer(owner, &dispatch(service, request));
    }
}

fn names(service: &mut Service) -> Vec<String> {
    let request = Request::List {
        directory: String::new(),
        trash: false,
        after: None,
        before: None,
    };
    let Reply::Listed { entries, .. } = dispatch(service, request) else {
        panic!("the root must be listed");
    };
    entries.into_iter().map(|entry| entry.name).collect()
}

#[test]
fn each_launch_records_every_refusal_and_loses_its_channel() {
    let mut service = service();
    let mut outcome;
    for _ in FORGED_CALLER_FIELDS {
        (service, outcome) = launch(service, strict);
        assert_eq!(outcome.unwrap(), Outcome::ChannelClosed);
    }
    for _ in 0..CRASHES {
        (service, outcome) = launch(service, strict);
        assert_eq!(outcome.unwrap(), Outcome::Crash);
    }
    (service, outcome) = launch(service, strict);
    assert_eq!(outcome.unwrap(), Outcome::Finished);
    assert_eq!(
        names(&mut service),
        [
            "idprobe-0-refused-1ff",
            "idprobe-1-refused-1ff",
            "idprobe-2-refused-1ff",
            "idprobe-3-refused-1ff",
            "idprobe-crash-0",
            "idprobe-crash-1",
            "idprobe-crash-2",
            "idprobe-finished",
        ]
    );
}

#[test]
fn an_owner_that_ignores_the_caller_field_is_reported() {
    let (mut service, outcome) = launch(service(), lenient);
    assert!(outcome.is_err());
    assert_eq!(
        names(&mut service),
        [
            "idprobe-0-answered",
            "idprobe-0-forged",
            "idprobe-0-refused-1ff",
        ]
    );
}

#[test]
fn an_accepted_request_clears_its_bit() {
    let (mut service, outcome) = launch(service(), |service, owner| {
        while let Ok(request) = read_message::<Request>(&mut *owner, MAX_REQUEST) {
            let reply = match request {
                Request::List { ref directory, .. } if directory == ".." => Reply::Listed {
                    entries: Vec::new(),
                    has_previous: false,
                    has_next: false,
                },
                request => dispatch(service, request),
            };
            answer(owner, &reply);
        }
    });
    assert_eq!(outcome.unwrap(), Outcome::ChannelClosed);
    assert_eq!(names(&mut service), ["idprobe-0-refused-1fe"]);
}

#[test]
fn a_silent_owner_is_not_a_closed_channel() {
    let (_, outcome) = launch(service(), |service, owner| {
        while let Ok(message) = read_message::<serde_json::Value>(&mut *owner, MAX_REQUEST) {
            if let Ok(request) = serde_json::from_value(message) {
                answer(owner, &dispatch(service, request));
            }
        }
    });
    assert!(outcome.is_err());
}
