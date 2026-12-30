use std::{cell::Cell, net::Ipv4Addr, rc::Rc};

use nagi_network_broker_contract::{
    deliver, prepare, Binding, ConnectTicket, Connected, Endpoint, Error, Request,
};

const FIRST: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
const OTHER: Ipv4Addr = Ipv4Addr::new(9, 9, 9, 9);
const LOCAL: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 3);

fn request() -> Request<'static> {
    Request {
        host: "example.com",
        port: 443,
    }
}

fn binding() -> Binding {
    Binding {
        peer: 1,
        session: 2,
        profile: 3,
        grant: 4,
        lease: 5,
    }
}

fn prepare_ticket(
    addresses: &[Ipv4Addr],
    selected_link: &[Ipv4Addr],
) -> Result<ConnectTicket, Error> {
    prepare(
        request(),
        binding(),
        binding(),
        |address| selected_link.contains(&address),
        || Ok(addresses.to_vec()),
    )
}

#[test]
fn authorization_precedes_lookup() {
    let mut current = binding();
    current.profile += 1;
    assert!(matches!(
        prepare(
            request(),
            binding(),
            current,
            |_| false,
            || panic!("unexpected lookup")
        ),
        Err(Error::BindingChanged)
    ));
}

#[test]
fn missing_consent_and_another_session_never_resolve() {
    for (expected, current) in [
        (
            Binding {
                grant: 0,
                ..binding()
            },
            Binding {
                grant: 0,
                ..binding()
            },
        ),
        (
            binding(),
            Binding {
                session: 6,
                ..binding()
            },
        ),
    ] {
        assert!(matches!(
            prepare(
                request(),
                expected,
                current,
                |_| false,
                || panic!("unexpected lookup")
            ),
            Err(Error::BindingChanged)
        ));
    }
}

#[test]
fn revoked_consent_prevents_dial_start() {
    let ticket = prepare_ticket(&[FIRST], &[]).unwrap();
    assert!(matches!(
        ticket.start(Binding {
            grant: 0,
            ..binding()
        }),
        Err(Error::BindingChanged)
    ));
}

#[test]
fn all_answers_must_be_allowed() {
    for (answers, selected_link) in [
        (vec![FIRST, LOCAL], vec![]),
        (vec![FIRST, OTHER], vec![OTHER]),
        (vec![Ipv4Addr::new(100, 64, 0, 1)], vec![]),
        (vec![Ipv4Addr::new(198, 18, 0, 1)], vec![]),
        (vec![Ipv4Addr::new(192, 0, 0, 1)], vec![]),
    ] {
        assert!(matches!(
            prepare_ticket(&answers, &selected_link),
            Err(Error::DestinationDenied)
        ));
    }
    assert!(matches!(
        prepare_ticket(&[FIRST; 65], &[]),
        Err(Error::InvalidResolution)
    ));
}

#[test]
fn numeric_and_alternate_names_never_bypass_destination_checks() {
    for host in [
        "0177.0.0.1",
        "127.1",
        "::ffff:127.0.0.1",
        "localhost",
        "0x7f000001",
        "0x1.2.0x3.0x4",
        "1.2.3.0xff",
    ] {
        assert!(matches!(
            prepare(
                Request { host, port: 443 },
                binding(),
                binding(),
                |_| false,
                || panic!("unexpected lookup")
            ),
            Err(Error::InvalidRequest)
        ));
    }
    assert!(matches!(
        prepare(
            Request {
                host: "127.0.0.1",
                port: 443
            },
            binding(),
            binding(),
            |_| false,
            || panic!("unexpected lookup")
        ),
        Err(Error::DestinationDenied)
    ));
}

#[test]
fn lease_change_before_start_returns_no_dial_target() {
    let mut current = binding();
    current.lease += 1;
    let ticket = prepare_ticket(&[FIRST], &[]).unwrap();
    assert!(matches!(ticket.start(current), Err(Error::BindingChanged)));
}

#[derive(Debug)]
struct Stream(Rc<Cell<usize>>);

impl Drop for Stream {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

#[test]
fn exact_endpoint_and_current_binding_are_required_at_delivery() {
    for (peer, current) in [
        (
            FIRST,
            Binding {
                lease: 6,
                ..binding()
            },
        ),
        (
            FIRST,
            Binding {
                grant: 6,
                ..binding()
            },
        ),
        (
            FIRST,
            Binding {
                session: 6,
                ..binding()
            },
        ),
        (OTHER, binding()),
    ] {
        let count = Rc::new(Cell::new(0));
        let attempt = prepare_ticket(&[FIRST, OTHER], &[])
            .unwrap()
            .start(binding())
            .unwrap();
        assert_eq!(
            attempt.endpoint(),
            Endpoint {
                address: FIRST,
                port: 443
            }
        );
        let result = deliver(
            attempt,
            current,
            Connected {
                endpoint: Endpoint {
                    address: peer,
                    port: 443,
                },
                stream: Stream(count.clone()),
            },
        );
        assert!(result.is_err());
        assert_eq!(count.get(), 1);
    }
}

#[test]
fn revoked_consent_during_connect_drops_the_undelivered_stream() {
    let dropped = Rc::new(Cell::new(0));
    let attempt = prepare_ticket(&[FIRST], &[])
        .unwrap()
        .start(binding())
        .unwrap();
    let endpoint = attempt.endpoint();
    let rejected = deliver(
        attempt,
        Binding {
            grant: 0,
            ..binding()
        },
        Connected {
            endpoint,
            stream: Stream(dropped.clone()),
        },
    );
    assert!(matches!(rejected, Err(Error::BindingChanged)));
    assert_eq!(dropped.get(), 1);
}

#[test]
fn exact_stream_is_returned_only_after_revalidation() {
    let count = Rc::new(Cell::new(0));
    let attempt = prepare_ticket(&[FIRST, OTHER], &[])
        .unwrap()
        .start(binding())
        .unwrap();
    let endpoint = attempt.endpoint();
    let stream = deliver(
        attempt,
        binding(),
        Connected {
            endpoint,
            stream: Stream(count.clone()),
        },
    )
    .unwrap();
    assert_eq!(count.get(), 0);
    drop(stream);
    assert_eq!(count.get(), 1);
}
