//! Simulated owner of one child and its selected-link DHCP state.

use std::num::NonZeroU32;

use crate::{Event, Generation, Link, State};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Child {
    link_id: NonZeroU32,
    generation: Generation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    None,
    Start { child: Child, link: NonZeroU32 },
    Stop(Child),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ownership {
    Absent,
    Active {
        child: Child,
        generation: Generation,
    },
    Stopping(Child),
}

pub struct NetworkService {
    link_id: NonZeroU32,
    link: Link,
    owner: Ownership,
}

impl NetworkService {
    pub fn new(link_id: NonZeroU32) -> Self {
        Self {
            link_id,
            link: Link::default(),
            owner: Ownership::Absent,
        }
    }

    pub fn state(&self) -> State {
        self.link.state
    }

    pub fn link_up(&mut self, link_id: NonZeroU32, now: u64, deadline: u64) -> Command {
        if link_id != self.link_id || self.owner != Ownership::Absent {
            return Command::None;
        }
        let Some(generation) = self.link.start(now, deadline) else {
            return Command::None;
        };
        let child = Child {
            link_id,
            generation,
        };
        self.owner = Ownership::Active { child, generation };
        Command::Start {
            child,
            link: link_id,
        }
    }

    pub fn link_down(&mut self, link_id: NonZeroU32) -> Command {
        if link_id != self.link_id {
            return Command::None;
        }
        self.link.disconnect();
        self.stop()
    }

    pub fn tick(&mut self, now: u64) -> Command {
        if self.link.tick(now) == State::Failed {
            return self.stop();
        }
        Command::None
    }

    pub fn client_event(&mut self, source: Child, now: u64, event: Event) -> Command {
        let Ownership::Active { child, generation } = self.owner else {
            return Command::None;
        };
        if child != source {
            return Command::None;
        }
        match self.link.receive(generation, now, event) {
            State::Online { generation, .. } => {
                self.owner = Ownership::Active { child, generation };
                Command::None
            }
            State::Failed => self.stop(),
            _ => Command::None,
        }
    }

    pub fn child_reaped(&mut self, source: Child) {
        match self.owner {
            Ownership::Active { child, .. } if child == source => {
                self.link.state = State::Failed;
                self.owner = Ownership::Absent;
            }
            Ownership::Stopping(child) if child == source => {
                self.owner = Ownership::Absent;
            }
            _ => {}
        }
    }

    fn stop(&mut self) -> Command {
        if let Ownership::Active { child, .. } = self.owner {
            self.owner = Ownership::Stopping(child);
            return Command::Stop(child);
        }
        Command::None
    }
}
