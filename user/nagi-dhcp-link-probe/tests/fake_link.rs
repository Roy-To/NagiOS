use nagi_dhcp_link_probe::{Event, Lease, Link, State};
use std::net::Ipv4Addr;

fn lease(last_octet: u8) -> Lease {
    Lease {
        address: Ipv4Addr::new(192, 0, 2, last_octet),
        router: Ipv4Addr::new(192, 0, 2, 1),
        dns: Ipv4Addr::new(192, 0, 2, 2),
    }
}

#[test]
fn renewal_and_expiry_invalidate_old_network_inputs() {
    let mut link = Link::default();
    let first = link.start(10, 20).unwrap();
    let second = match link.receive(first, 15, Event::Bound(lease(10), 40)) {
        State::Online {
            generation,
            lease: current,
            ..
        } => {
            assert_eq!(current, lease(10));
            generation
        }
        other => panic!("expected an online lease, got {other:?}"),
    };
    assert_ne!(first, second);
    let renewed = link.receive(second, 25, Event::Bound(lease(11), 60));
    assert!(matches!(renewed, State::Online { lease: current, .. } if current == lease(11)));
    assert_eq!(link.receive(second, 30, Event::Failed), renewed);
    assert_eq!(link.tick(60), State::Failed);
}

#[test]
fn cable_reconnect_rejects_an_old_client_result() {
    let mut link = Link::default();
    let old = link.start(10, 20).unwrap();
    link.disconnect();
    let current = link.start(11, 21).unwrap();
    assert_ne!(old, current);
    assert_eq!(
        link.receive(old, 12, Event::Bound(lease(10), 50)),
        State::Acquiring {
            generation: current,
            deadline: 21
        }
    );
    assert_eq!(link.tick(21), State::Failed);
    assert_eq!(
        link.receive(current, 22, Event::Bound(lease(10), 50)),
        State::Failed
    );
}

#[test]
fn renewal_failure_withdraws_route_and_dns_before_expiry() {
    let mut link = Link::default();
    let pending = link.start(1, 5).unwrap();
    let State::Online { generation, .. } = link.receive(pending, 2, Event::Bound(lease(10), 10))
    else {
        panic!("expected a lease");
    };
    assert_eq!(link.receive(generation, 5, Event::Failed), State::Failed);
    assert_eq!(
        link.receive(generation, 6, Event::Bound(lease(10), 10)),
        State::Failed
    );
}

#[test]
fn invalid_dns_and_clock_regression_never_publish_a_lease() {
    let mut link = Link::default();
    let first = link.start(10, 20).unwrap();
    let mut invalid = lease(10);
    invalid.dns = Ipv4Addr::UNSPECIFIED;
    assert_eq!(
        link.receive(first, 11, Event::Bound(invalid, 50)),
        State::Failed
    );
    let next = link.start(12, 20).unwrap();
    assert!(matches!(
        link.receive(next, 14, Event::Bound(lease(10), 50)),
        State::Online { .. }
    ));
    assert_eq!(link.tick(13), State::Failed);
}
