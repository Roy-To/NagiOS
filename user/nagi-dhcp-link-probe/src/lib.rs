//! Host-only state model for a DHCP client attached to one selected link.

use std::net::Ipv4Addr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Generation(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lease {
    pub address: Ipv4Addr,
    pub router: Ipv4Addr,
    pub dns: Ipv4Addr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Offline,
    Acquiring {
        generation: Generation,
        deadline: u64,
    },
    Online {
        generation: Generation,
        lease: Lease,
        deadline: u64,
    },
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Bound(Lease, u64),
    Failed,
}

pub struct Link {
    state: State,
    generation: u64,
    last_tick: u64,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            state: State::Offline,
            generation: 0,
            last_tick: 0,
        }
    }
}

impl Link {
    fn next_generation(&mut self) -> Option<Generation> {
        self.generation = self.generation.checked_add(1)?;
        Some(Generation(self.generation))
    }

    pub fn start(&mut self, now: u64, deadline: u64) -> Option<Generation> {
        let _ = self.tick(now);
        if deadline <= now || now < self.last_tick {
            self.state = State::Failed;
            return None;
        }
        let Some(generation) = self.next_generation() else {
            self.state = State::Failed;
            return None;
        };
        self.state = State::Acquiring {
            generation,
            deadline,
        };
        Some(generation)
    }

    pub fn disconnect(&mut self) {
        self.state = State::Offline;
    }

    pub fn tick(&mut self, now: u64) -> State {
        if now < self.last_tick
            || matches!(self.state,
                State::Acquiring { deadline, .. } | State::Online { deadline, .. }
                    if now >= deadline)
        {
            self.state = State::Failed;
        }
        self.last_tick = self.last_tick.max(now);
        self.state
    }

    pub fn receive(&mut self, source: Generation, now: u64, event: Event) -> State {
        let current = match self.tick(now) {
            State::Acquiring { generation, .. } | State::Online { generation, .. } => generation,
            state => return state,
        };
        if source != current {
            return self.state;
        }
        self.state = match event {
            Event::Bound(lease, deadline) if deadline > now && valid(lease) => {
                match self.next_generation() {
                    Some(generation) => State::Online {
                        generation,
                        lease,
                        deadline,
                    },
                    None => State::Failed,
                }
            }
            _ => State::Failed,
        };
        self.state
    }
}

fn valid(lease: Lease) -> bool {
    [lease.address, lease.router, lease.dns]
        .into_iter()
        .all(|address| {
            !address.is_unspecified()
                && !address.is_loopback()
                && !address.is_multicast()
                && !address.is_broadcast()
        })
}

pub mod service;
