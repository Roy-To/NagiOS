use std::{net::Ipv4Addr, num::NonZeroU32};

use nagi_dhcp_link_probe::{
    Event, Lease, State,
    service::{Command, NetworkService},
};

const LINK: NonZeroU32 = NonZeroU32::new(7).unwrap();
const OTHER_LINK: NonZeroU32 = NonZeroU32::new(9).unwrap();
const LEASE: Lease = Lease {
    address: Ipv4Addr::new(192, 0, 2, 8),
    router: Ipv4Addr::new(192, 0, 2, 1),
    dns: Ipv4Addr::new(192, 0, 2, 2),
};

#[test]
fn boot_with_no_link_keeps_the_service_offline() {
    let mut service = NetworkService::new(LINK);
    assert_eq!(service.tick(0), Command::None);
    assert_eq!(service.state(), State::Offline);
    assert_eq!(service.link_up(OTHER_LINK, 1, 10), Command::None);
    assert_eq!(service.state(), State::Offline);
}

#[test]
fn unplug_withdraws_lease_before_reap_and_blocks_replacement() {
    let mut service = NetworkService::new(LINK);
    let Command::Start { child, .. } = service.link_up(LINK, 1, 10) else {
        panic!("expected start");
    };
    assert_eq!(
        service.client_event(child, 2, Event::Bound(LEASE, 20)),
        Command::None
    );
    assert!(matches!(service.state(), State::Online { .. }));
    assert_eq!(service.link_down(LINK), Command::Stop(child));
    assert_eq!(service.state(), State::Offline);
    assert_eq!(service.link_up(LINK, 3, 10), Command::None);
    assert_eq!(
        service.client_event(child, 4, Event::Bound(LEASE, 30)),
        Command::None
    );
    assert_eq!(service.state(), State::Offline);
    service.child_reaped(child);
    assert!(
        matches!(service.link_up(LINK, 5, 10), Command::Start { child: replacement, .. } if child != replacement)
    );
}

#[test]
fn expiry_and_exit_ignore_old_child_events() {
    let mut service = NetworkService::new(LINK);
    let Command::Start { child, .. } = service.link_up(LINK, 1, 10) else {
        panic!("expected start");
    };
    assert_eq!(service.tick(10), Command::Stop(child));
    assert_eq!(service.state(), State::Failed);
    service.child_reaped(child);
    let Command::Start { child: next, .. } = service.link_up(LINK, 11, 20) else {
        panic!("expected replacement");
    };
    service.child_reaped(child);
    assert_eq!(
        service.client_event(child, 12, Event::Bound(LEASE, 40)),
        Command::None
    );
    assert!(matches!(service.state(), State::Acquiring { .. }));
    service.child_reaped(next);
    assert_eq!(service.state(), State::Failed);
}

#[test]
fn renewal_replaces_the_lease_generation_and_expiry_as_one_state() {
    let mut service = NetworkService::new(LINK);
    let Command::Start { child, .. } = service.link_up(LINK, 1, 10) else {
        panic!("expected start");
    };
    assert_eq!(
        service.client_event(child, 2, Event::Bound(LEASE, 20)),
        Command::None
    );
    let State::Online {
        generation: first, ..
    } = service.state()
    else {
        panic!("expected original lease");
    };

    let renewed = Lease {
        address: Ipv4Addr::new(192, 0, 2, 18),
        ..LEASE
    };
    assert_eq!(
        service.client_event(child, 19, Event::Bound(renewed, 30)),
        Command::None
    );
    let State::Online {
        generation,
        lease,
        deadline,
    } = service.state()
    else {
        panic!("expected renewed lease");
    };
    assert_ne!(generation, first);
    assert_eq!((lease, deadline), (renewed, 30));
    assert_eq!(service.tick(20), Command::None);
    assert!(matches!(service.state(), State::Online { .. }));
    assert_eq!(service.tick(30), Command::Stop(child));
    assert_eq!(service.state(), State::Failed);
    assert_eq!(service.link_up(LINK, 31, 40), Command::None);
    service.child_reaped(child);
    assert!(matches!(
        service.link_up(LINK, 32, 40),
        Command::Start { child: replacement, .. } if replacement != child
    ));
}

#[test]
fn another_link_at_the_same_generation_cannot_publish_or_reap() {
    let mut service = NetworkService::new(LINK);
    let mut unrelated = NetworkService::new(OTHER_LINK);
    let Command::Start { child, .. } = service.link_up(LINK, 1, 10) else {
        panic!("expected selected-link child");
    };
    let Command::Start { child: other, .. } = unrelated.link_up(OTHER_LINK, 1, 10) else {
        panic!("expected unrelated child");
    };

    assert_eq!(
        service.client_event(other, 2, Event::Bound(LEASE, 30)),
        Command::None
    );
    assert!(matches!(service.state(), State::Acquiring { .. }));
    service.child_reaped(other);
    assert!(matches!(service.state(), State::Acquiring { .. }));
    assert_eq!(service.link_up(LINK, 3, 10), Command::None);
    assert_eq!(
        service.client_event(child, 4, Event::Bound(LEASE, 30)),
        Command::None
    );
    assert!(matches!(service.state(), State::Online { .. }));
}
