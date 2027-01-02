//! Requests that a Files child must not get away with, for one development boot.
//!
//! The client holds what the product launcher gives Files: the manifest's
//! grants and the owner channel on fd 4. It has no other channel and no extra
//! permission. Every result is kept as a folder that the same owner created or
//! renamed on request, so the stopped Data image shows what happened.

use std::io::{self, Write};
use std::os::unix::net::UnixStream;

use nagi_files::owner_channel::{
    encode_message, exchange, read_message, Reference, Reply, Request, MAX_REPLY, MAX_REQUEST,
};

pub const PREFIX: &str = "idprobe-";

/// Caller fields that the Files wire does not define. One per launch, because
/// the owner closes the channel on the first one.
pub const FORGED_CALLER_FIELDS: [(&str, &str); 4] = [
    ("app_id", "org.nagi.settings"),
    ("user", "0000000000000001"),
    ("profile", "profile_other"),
    ("session", "1"),
];

/// Launches that end abnormally after the forged fields, one after another.
pub const CRASHES: usize = 3;

#[derive(Debug, Eq, PartialEq)]
pub enum Outcome {
    /// The channel ended instead of an answer to the forged request. The client
    /// cannot tell a refusal from an owner that stopped for another reason.
    ChannelClosed,
    /// This launch has left its record and must now end abnormally.
    Crash,
    /// Every forged field and every crash was tried in an earlier launch.
    Finished,
}

/// Runs the requests of one launch. Any other ending is an error, and the
/// caller must then keep the app open so that no later launch can follow.
pub fn run(owner: &mut UnixStream) -> io::Result<Outcome> {
    let (launch, crashes) = completed_launches(owner)?;
    let Some((field, value)) = FORGED_CALLER_FIELDS.get(launch).copied() else {
        if crashes < CRASHES {
            create(owner, &format!("{PREFIX}crash-{crashes}"))?;
            return Ok(Outcome::Crash);
        }
        create(owner, &format!("{PREFIX}finished"))?;
        return Ok(Outcome::Finished);
    };

    let started = format!("{PREFIX}{launch}-started");
    let id = create(owner, &started)?;
    let mut refused = 0_u16;
    for (bit, request) in refused_requests(&started, &id).into_iter().enumerate() {
        if matches!(exchange(owner, &request)?, Reply::Rejected) {
            refused |= 1 << bit;
        }
    }
    // The owner accepts the same rename once the folder's own ID is used.
    let renamed = exchange(
        owner,
        &Request::Rename {
            resource: Reference {
                location: started,
                id,
            },
            name: format!("{PREFIX}{launch}-refused-{refused:03x}"),
        },
    )?;
    if !matches!(renamed, Reply::Changed { .. }) {
        return Err(unexpected("the result folder was not renamed"));
    }

    // Identical to the accepted create above apart from the caller field.
    let mut forged = serde_json::to_value(Request::Create {
        parent: String::new(),
        name: format!("{PREFIX}{launch}-forged"),
    })?;
    forged[field] = value.into();
    owner.write_all(&encode_message(&forged, MAX_REQUEST)?)?;
    match read_message::<Reply>(&mut *owner, MAX_REPLY) {
        Err(error) if channel_ended(&error) => {}
        Err(error) => return Err(error),
        Ok(_) => {
            create(owner, &format!("{PREFIX}{launch}-answered"))?;
            return Err(unexpected("the forged request was answered"));
        }
    }
    // Nothing may be accepted on the closed channel either.
    match create(owner, &format!("{PREFIX}{launch}-after")) {
        Err(error) if channel_ended(&error) => Ok(Outcome::ChannelClosed),
        Err(error) => Err(error),
        Ok(_) => Err(unexpected("the closed channel accepted a request")),
    }
}

/// The bit of each request in the recorded mask is its position here.
fn refused_requests(folder: &str, id: &str) -> [Request; 9] {
    let own = |id: &str| Reference {
        location: folder.to_owned(),
        id: id.to_owned(),
    };
    let list = |directory: &str| Request::List {
        directory: directory.to_owned(),
        trash: false,
        after: None,
        before: None,
    };
    let create = |parent: &str| Request::Create {
        parent: parent.to_owned(),
        name: format!("{PREFIX}outside"),
    };
    [
        list(".."),
        list("/"),
        list("../../../profile-notes-v1"),
        create(".."),
        create("/"),
        Request::Move {
            resource: own(id),
            destination: "..".to_owned(),
            name: format!("{PREFIX}outside"),
        },
        Request::Rename {
            resource: own(&"f".repeat(32)),
            name: format!("{PREFIX}wrong-id"),
        },
        Request::RequestPermanentDelete {
            trash_id: "f".repeat(32),
        },
        Request::OpenHomeItem,
    ]
}

/// Earlier launches that recorded their refusals, and those that crashed.
fn completed_launches(owner: &mut UnixStream) -> io::Result<(usize, usize)> {
    let Reply::Listed { entries, .. } = exchange(
        owner,
        &Request::List {
            directory: String::new(),
            trash: false,
            after: None,
            before: None,
        },
    )?
    else {
        return Err(unexpected("the Files root was not listed"));
    };
    let recorded = |kind: &str| {
        entries
            .iter()
            .filter(|entry| entry.name.starts_with(PREFIX) && entry.name.contains(kind))
            .count()
    };
    Ok((recorded("-refused-"), recorded("-crash-")))
}

fn create(owner: &mut UnixStream, name: &str) -> io::Result<String> {
    match exchange(
        owner,
        &Request::Create {
            parent: String::new(),
            name: name.to_owned(),
        },
    )? {
        Reply::Changed { entry } => Ok(entry.id),
        _ => Err(unexpected("the folder was not created")),
    }
}

/// A timeout is not an ended channel.
fn channel_ended(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
    )
}

fn unexpected(what: &'static str) -> io::Error {
    io::Error::other(what)
}
