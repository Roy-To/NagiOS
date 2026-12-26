//! Synthetic contract for the S-4 outbound connection broker.
//!
//! The fixture supplies already-authenticated authority and a resolver for the
//! current lease. The owner must compare the current authority and consume a
//! ticket under the same ordering as lease updates. Dial completion happens
//! outside that ordering. No socket, process, DNS cache, or wire API is supplied.

use std::net::Ipv4Addr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub host: &'a str,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub peer: u64,
    pub session: u64,
    pub profile: u64,
    pub grant: u64,
    pub lease: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub address: Ipv4Addr,
    pub port: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    BindingChanged,
    InvalidRequest,
    InvalidResolution,
    DestinationDenied,
    EndpointMismatch,
}

#[derive(Debug)]
pub struct ConnectTicket {
    endpoint: Endpoint,
    binding: Binding,
}

#[derive(Debug)]
pub struct ConnectAttempt(ConnectTicket);

pub struct Connected<T> {
    pub endpoint: Endpoint,
    pub stream: T,
}

/// The caller supplies the expected binding for the approved request and the
/// owner's current binding for that same request. Revocation or absent consent
/// must stop at the owner, before calling this function.
pub fn prepare(
    request: Request<'_>,
    expected: Binding,
    current: Binding,
    is_selected_link_or_self: impl Fn(Ipv4Addr) -> bool,
    resolve: impl FnOnce() -> Result<Vec<Ipv4Addr>, Error>,
) -> Result<ConnectTicket, Error> {
    check_binding(expected, current)?;
    if request.port == 0 {
        return Err(Error::InvalidRequest);
    }
    let addresses = if let Ok(address) = request.host.parse::<Ipv4Addr>() {
        vec![address]
    } else {
        if !canonical_dns_name(request.host) {
            return Err(Error::InvalidRequest);
        }
        resolve()?
    };
    if addresses.is_empty() || addresses.len() > 64 {
        return Err(Error::InvalidResolution);
    }
    if addresses
        .iter()
        .any(|&address| !public_address(address) || is_selected_link_or_self(address))
    {
        return Err(Error::DestinationDenied);
    }
    Ok(ConnectTicket {
        endpoint: Endpoint {
            address: addresses[0],
            port: request.port,
        },
        binding: expected,
    })
}

impl ConnectTicket {
    pub fn start(self, current: Binding) -> Result<ConnectAttempt, Error> {
        check_binding(self.binding, current)?;
        Ok(ConnectAttempt(self))
    }
}

impl ConnectAttempt {
    pub fn endpoint(&self) -> Endpoint {
        self.0.endpoint
    }
}

/// Take ownership of the synthetic transport outcome. Rejection drops it.
pub fn deliver<T>(
    attempt: ConnectAttempt,
    current: Binding,
    connected: Connected<T>,
) -> Result<T, Error> {
    let ConnectAttempt(ticket) = attempt;
    check_binding(ticket.binding, current)?;
    if ticket.endpoint != connected.endpoint {
        return Err(Error::EndpointMismatch);
    }
    Ok(connected.stream)
}

fn check_binding(expected: Binding, current: Binding) -> Result<(), Error> {
    if expected != current
        || [
            current.peer,
            current.session,
            current.profile,
            current.grant,
            current.lease,
        ]
        .contains(&0)
    {
        return Err(Error::BindingChanged);
    }
    Ok(())
}

fn canonical_dns_name(name: &str) -> bool {
    let Some((_, top_level)) = name.rsplit_once('.') else {
        return false;
    };
    name.len() <= 253
        && top_level.bytes().any(|c| c.is_ascii_lowercase())
        && !name.split('.').all(|label| {
            label.bytes().all(|c| c.is_ascii_digit())
                || label.strip_prefix("0x").is_some_and(|digits| {
                    !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_hexdigit())
                })
        })
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

fn public_address(address: Ipv4Addr) -> bool {
    !matches!(
        address.octets(),
        [0 | 10 | 127 | 224..=255, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    )
}
