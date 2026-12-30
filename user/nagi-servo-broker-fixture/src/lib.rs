//! Test-only adapter for the Servo embedder's supplied stream.

use std::net::Ipv4Addr;

use nagi_network_broker_contract::{
    Binding, Connected, Endpoint, Error, Request, deliver, prepare,
};

pub fn connect<T>(
    request: Request<'_>,
    expected: Binding,
    current: impl Fn() -> Binding,
    resolver: impl FnOnce() -> Result<Vec<Ipv4Addr>, Error>,
    dial: impl FnOnce(Endpoint) -> Result<Connected<T>, Error>,
) -> Result<T, Error> {
    // The synthetic network has no additional selected-link or self addresses.
    let ticket = prepare(request, expected, current(), |_| false, resolver)?;
    let attempt = ticket.start(current())?;
    let connected = dial(attempt.endpoint())?;
    deliver(attempt, current(), connected)
}
