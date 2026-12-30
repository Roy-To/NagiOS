use std::{
    cell::Cell,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
};

use nagi_network_broker_contract::{Binding, Connected, Error, Request};
use nagi_servo_broker_fixture::connect;

const ADDRESS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
const REQUEST: Request<'_> = Request {
    host: "fixture.invalid",
    port: 18080,
};
const BINDING: Binding = Binding {
    peer: 1,
    session: 2,
    profile: 3,
    grant: 4,
    lease: 5,
};

#[test]
fn checked_endpoint_returns_the_supplied_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stream = connect(
        REQUEST,
        BINDING,
        || BINDING,
        || Ok(vec![ADDRESS]),
        |endpoint| {
            assert_eq!(endpoint.address, ADDRESS);
            assert_eq!(endpoint.port, REQUEST.port);
            Ok(Connected {
                endpoint,
                stream: TcpStream::connect(listener.local_addr().unwrap()).unwrap(),
            })
        },
    )
    .unwrap();
    let (mut server, _) = listener.accept().unwrap();
    server.write_all(b"ok").unwrap();
    let mut reply = [0; 2];
    (&stream).read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"ok");
}

#[test]
fn denied_address_never_dials() {
    for address in [
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::BROADCAST,
    ] {
        let outcome = connect::<()>(
            REQUEST,
            BINDING,
            || BINDING,
            || Ok(vec![ADDRESS, address]),
            |_| panic!("must not dial for a reply containing {address}"),
        );
        assert_eq!(outcome, Err(Error::DestinationDenied));
    }
}

#[test]
fn changed_lease_after_dial_drops_the_outcome() {
    struct DropMarker<'a>(&'a Cell<bool>);
    impl Drop for DropMarker<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }
    let current = Cell::new(BINDING);
    let dropped = Cell::new(false);
    let result = connect(
        REQUEST,
        BINDING,
        || current.get(),
        || Ok(vec![ADDRESS]),
        |endpoint| {
            current.set(Binding {
                lease: 6,
                ..BINDING
            });
            Ok(Connected {
                endpoint,
                stream: DropMarker(&dropped),
            })
        },
    );
    assert!(matches!(result, Err(Error::BindingChanged)));
    assert!(dropped.get());
}

#[test]
fn binding_change_during_resolution_never_dials() {
    let current = Cell::new(BINDING);
    let result = connect::<()>(
        REQUEST,
        BINDING,
        || current.get(),
        || {
            current.set(Binding {
                session: BINDING.session + 1,
                ..BINDING
            });
            Ok(vec![ADDRESS])
        },
        |_| panic!("must not dial after the session changes"),
    );
    assert_eq!(result, Err(Error::BindingChanged));
}

#[test]
fn resolver_failure_does_not_attempt_a_connection() {
    let result = connect::<()>(
        REQUEST,
        BINDING,
        || BINDING,
        || Err(Error::DestinationDenied),
        |_| panic!("must not dial after name resolution failed"),
    );
    assert_eq!(result, Err(Error::DestinationDenied));
}
