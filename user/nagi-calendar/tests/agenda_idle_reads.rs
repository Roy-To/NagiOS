//! Opt-in host measurement. Run the agenda_idle_reads release test with
//! `-- --ignored --nocapture` to print owner reads per second after first paint.
#![cfg(all(unix, feature = "linux-product-entry"))]

use nagi_calendar_core::{
    model::{EventDraft, Schedule},
    store::{EventStore, InMemoryStore, SequentialIds},
    time::{Date, FixedClock},
    AppId,
};
use nagi_calendar_product::{
    owner_channel::{dispatch_request, read_request, write_reply, CalendarOwnerClient},
    product::CalendarProductRuntime,
    snapshot_session::{CalendarSnapshotProvider, SnapshotProviderError},
};
use nagi_desktop_surface_contract::{
    SurfaceClientConfig, SurfaceOwnerBinding, SurfaceReady, SurfaceServer, SurfaceServerError,
};
use nagi_localization::Locale;
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot};
use std::{
    io,
    net::Shutdown,
    os::unix::net::UnixStream,
    thread,
    time::{Duration, Instant},
};

const SECONDS: usize = 10;

struct ReadOnlyOwner {
    snapshot: Snapshot,
    reads: Vec<Instant>,
}

impl CalendarSnapshotProvider for ReadOnlyOwner {
    fn read_snapshot(&mut self) -> Result<Option<Snapshot>, SnapshotProviderError> {
        self.reads.push(Instant::now());
        Ok(Some(self.snapshot.clone()))
    }

    fn create_initial(&mut self, _: &[u8]) -> ConditionalWriteOutcome<SnapshotProviderError> {
        panic!("idle agenda attempted to create a snapshot")
    }

    fn replace(&mut self, _: Revision, _: &[u8]) -> ConditionalWriteOutcome<SnapshotProviderError> {
        panic!("idle agenda attempted to replace a snapshot")
    }
}

fn typical_snapshot() -> Snapshot {
    let mut store = InMemoryStore::new(FixedClock(1_000_000), SequentialIds::new(), 1_000).unwrap();
    let calendar = store.create_calendar("Synthetic Calendar", None).unwrap();
    let schedule = Schedule::AllDay {
        start: Date::new(2000, 1, 1).unwrap(),
        end_exclusive: Date::new(2100, 1, 1).unwrap(),
    };
    for index in 0..100 {
        let mut draft = EventDraft::new(
            calendar.id.clone(),
            format!("Synthetic event {index}"),
            schedule.clone(),
        );
        draft.description = "a".repeat(128);
        store.create(draft).unwrap();
    }
    Snapshot::new(
        Revision::new(1).unwrap(),
        store.snapshot().to_bytes().unwrap(),
    )
}

#[test]
#[ignore = "ten-second wall-clock measurement of idle Calendar owner reads"]
fn measure_idle_agenda_owner_reads() {
    let snapshot = typical_snapshot();
    let snapshot_bytes = snapshot.bytes.len();
    let (client, mut channel) = UnixStream::pair().unwrap();
    let owner = thread::spawn(move || {
        let mut provider = ReadOnlyOwner {
            snapshot,
            reads: Vec::new(),
        };
        loop {
            match read_request(&mut channel) {
                Ok(request) => {
                    let reply = dispatch_request(&mut provider, request);
                    write_reply(&mut channel, &reply).unwrap();
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return provider.reads,
                Err(e) => panic!("owner request failed: {e}"),
            }
        }
    });

    let (surface, desktop) = UnixStream::pair().unwrap();
    desktop
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let input = desktop.try_clone().unwrap();
    let ready = SurfaceReady {
        surface_id: 31,
        surface_generation: 9,
        max_width: 320,
        max_height: 200,
    };
    let binding = SurfaceOwnerBinding::new("calendar-idle", 44, 5, 31, 9).unwrap();
    let config = SurfaceClientConfig {
        app_id: AppId::from_identifier(b"org.nagi.calendar"),
        desktop_id: AppId::from_identifier(b"org.nagi.desktop"),
        correlation_id: ready.correlation_id(),
    };
    let mut server = SurfaceServer::new(desktop, binding, config, ready).unwrap();
    server.initialize().unwrap();
    let app = thread::spawn(move || {
        let mut runtime = CalendarProductRuntime::from_inherited_stream(surface).unwrap();
        runtime
            .install_owner_channel(CalendarOwnerClient::new(client))
            .unwrap();
        runtime.run_agenda(Locale::EnUs).unwrap();
    });

    while !server
        .receive_frame()
        .unwrap()
        .expect("missing first frame")
    {}
    let start = Instant::now();
    let frame = server.presented_frame().unwrap();
    assert_eq!((frame.width, frame.height), (320, 200));
    let end = start + Duration::from_secs(SECONDS as u64);
    let close = thread::spawn(move || {
        thread::sleep(end.saturating_duration_since(Instant::now()));
        input.shutdown(Shutdown::Write).unwrap();
    });
    assert!(
        matches!(server.receive_frame(), Err(SurfaceServerError::PeerClosed)),
        "unchanged agenda sent another frame"
    );
    assert!(
        Instant::now() >= end,
        "agenda closed before the idle window ended"
    );
    close.join().unwrap();
    app.join().unwrap();
    let reads = owner.join().unwrap();

    // Use a fixed half-open interval even if the closing thread wakes up late.
    let mut per_second = [0usize; SECONDS];
    let mut startup = 0;
    let mut after = 0;
    for time in reads {
        if time < start {
            startup += 1;
        } else if time < end {
            per_second[(time - start).as_secs() as usize] += 1;
        } else {
            after += 1;
        }
    }
    assert!(startup > 0, "missing initial snapshot read");
    let idle_reads: usize = per_second.iter().sum();
    println!(
        "calendar_idle seconds={SECONDS} snapshot_bytes={snapshot_bytes} startup_reads={startup} \
         idle_reads={idle_reads} reads_per_second={per_second:?} after_reads={after} \
         idle_snapshot_bytes={} frame_commits=1 writes=0",
        idle_reads * snapshot_bytes,
    );
}
