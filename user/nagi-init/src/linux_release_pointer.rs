use nagi_desktop_surface_contract::SurfaceInputKind;

const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const REL_WHEEL_HI_RES: u16 = 11;
const REL_HWHEEL_HI_RES: u16 = 12;
const BTN_LEFT: u16 = 0x110;
const BTN_MIDDLE: u16 = 0x112;
const MAX_RECORDS: usize = 64;

#[derive(Clone, Copy)]
struct Record {
    kind: u16,
    code: u16,
    value: i32,
    monotonic_ns: Option<u64>,
}

pub(super) struct Report {
    pub(super) events: Vec<SurfaceInputKind>,
    pub(super) event_monotonic_ns: Vec<Option<u64>>,
    pub(super) reset: bool,
}

struct PointerState {
    width: u16,
    height: u16,
    x: u16,
    y: u16,
    held: u8,
    pending: Vec<Record>,
    recovering: bool,
}

impl PointerState {
    fn new(width: u16, height: u16) -> Self {
        assert!(width > 0 && height > 0);
        Self {
            width,
            height,
            x: width / 2,
            y: height / 2,
            held: 0,
            pending: Vec::new(),
            recovering: false,
        }
    }

    fn push(&mut self, record: Record) -> Option<Report> {
        if (record.kind, record.code) == (EV_SYN, SYN_REPORT) {
            if std::mem::take(&mut self.recovering) {
                return Some(self.reset());
            }
            return Some(self.publish());
        }
        if (record.kind, record.code) == (EV_SYN, SYN_DROPPED) || self.pending.len() == MAX_RECORDS
        {
            self.pending.clear();
            self.recovering = true;
        }
        if !self.recovering {
            self.pending.push(record);
        }
        None
    }

    fn reset(&mut self) -> Report {
        self.pending.clear();
        let held = std::mem::take(&mut self.held);
        let events: Vec<SurfaceInputKind> = (1..=3)
            .filter(|button| held & (1 << (button - 1)) != 0)
            .map(|button| SurfaceInputKind::PointerButton {
                button,
                pressed: false,
                x: self.x,
                y: self.y,
            })
            .collect();
        Report {
            event_monotonic_ns: vec![None; events.len()],
            events,
            reset: true,
        }
    }

    fn publish(&mut self) -> Report {
        let high_resolution = |code| {
            self.pending
                .iter()
                .any(|event| event.kind == EV_REL && event.code == code)
        };
        let high_vertical = high_resolution(REL_WHEEL_HI_RES);
        let high_horizontal = high_resolution(REL_HWHEEL_HI_RES);
        let mut events = Vec::new();
        let mut event_monotonic_ns = Vec::new();
        for record in self.pending.drain(..) {
            let value = record.value;
            let event = match (record.kind, record.code) {
                (EV_REL, REL_X) => {
                    self.x = i32::from(self.x)
                        .saturating_add(value)
                        .clamp(0, i32::from(self.width - 1)) as u16;
                    SurfaceInputKind::PointerMotion {
                        x: self.x,
                        y: self.y,
                    }
                }
                (EV_REL, REL_Y) => {
                    self.y = i32::from(self.y)
                        .saturating_add(value)
                        .clamp(0, i32::from(self.height - 1)) as u16;
                    SurfaceInputKind::PointerMotion {
                        x: self.x,
                        y: self.y,
                    }
                }
                (EV_KEY, BTN_LEFT..=BTN_MIDDLE) if matches!(value, 0 | 1) => {
                    let button = record.code - BTN_LEFT + 1;
                    let mask = 1 << (button - 1);
                    let pressed = value == 1;
                    if (self.held & mask != 0) == pressed {
                        continue;
                    }
                    self.held ^= mask;
                    SurfaceInputKind::PointerButton {
                        button,
                        pressed,
                        x: self.x,
                        y: self.y,
                    }
                }
                (EV_REL, code) if value != 0 => {
                    let (horizontal, vertical) = match code {
                        REL_WHEEL_HI_RES => (0, value),
                        REL_HWHEEL_HI_RES => (value, 0),
                        REL_WHEEL if !high_vertical => (0, value.saturating_mul(120)),
                        REL_HWHEEL if !high_horizontal => (value.saturating_mul(120), 0),
                        _ => continue,
                    };
                    SurfaceInputKind::PointerWheel {
                        x: self.x,
                        y: self.y,
                        horizontal: wheel_delta(horizontal),
                        vertical: wheel_delta(vertical),
                    }
                }
                _ => continue,
            };
            if matches!(event, SurfaceInputKind::PointerMotion { .. })
                && matches!(events.last(), Some(SurfaceInputKind::PointerMotion { .. }))
            {
                events.pop();
                event_monotonic_ns.pop();
            }
            events.push(event);
            event_monotonic_ns.push(record.monotonic_ns);
        }
        Report {
            events,
            event_monotonic_ns,
            reset: false,
        }
    }
}

fn wheel_delta(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{PointerState, Record, Report, BTN_LEFT, MAX_RECORDS, REL_X, REL_Y};
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};

    const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
    const EVIOCSCLOCKID: libc::c_ulong = 0x4004_45a0;

    pub(in super::super) struct PointerDevice {
        device: File,
        clock_is_monotonic: bool,
        state: PointerState,
    }

    impl PointerDevice {
        /// Retain a single unambiguous root-owned relative pointer. A device
        /// already held by the keyboard or another owner is left alone.
        pub(in super::super) fn open(width: u16, height: u16) -> Option<Self> {
            let mut selected = None;
            for entry in fs::read_dir("/dev/input").ok()?.flatten() {
                let name = entry.file_name();
                let Some(number) = name.to_str().and_then(|name| name.strip_prefix("event")) else {
                    continue;
                };
                if number.is_empty() || !number.bytes().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                let path = entry.path();
                let Ok(expected) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if !trusted(&expected) {
                    continue;
                }
                let Ok(device) = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOFOLLOW)
                    .open(path)
                else {
                    continue;
                };
                let Ok(opened) = device.metadata() else {
                    continue;
                };
                if !trusted(&opened) || opened.rdev() != expected.rdev() || !supported(&device) {
                    continue;
                }
                // SAFETY: the evdev ioctl takes a scalar grab flag.
                if unsafe { libc::ioctl(device.as_raw_fd(), EVIOCGRAB as _, 1) } < 0 {
                    continue;
                }
                let clock_is_monotonic = unsafe {
                    libc::ioctl(
                        device.as_raw_fd(),
                        EVIOCSCLOCKID as _,
                        &libc::CLOCK_MONOTONIC,
                    ) == 0
                };
                if selected.is_some() {
                    return None;
                }
                selected = Some((device, clock_is_monotonic));
            }
            let (device, clock_is_monotonic) = selected?;
            Some(Self {
                device,
                clock_is_monotonic,
                state: PointerState::new(width, height),
            })
        }

        pub(in super::super) fn read_report(&mut self) -> io::Result<Option<Report>> {
            for _ in 0..MAX_RECORDS {
                let Some(record) = self.read_record()? else {
                    break;
                };
                if let Some(report) = self.state.push(record) {
                    return Ok(Some(report));
                }
            }
            Ok(None)
        }

        /// No event read at the previous surface can activate the next one.
        /// If the device cannot be drained within the bound, drop it.
        pub(in super::super) fn reset_route(&mut self) -> io::Result<()> {
            self.state.reset();
            self.state.recovering = false;
            for _ in 0..4 * MAX_RECORDS {
                if self.read_record()?.is_none() {
                    return Ok(());
                }
            }
            Err(io::Error::other("pointer still has input at route switch"))
        }

        fn read_record(&mut self) -> io::Result<Option<Record>> {
            // Linux x86_64 input_event: timeval then type, code and value.
            let mut bytes = [0; 24];
            match self.device.read(&mut bytes) {
                Ok(24) => Ok(Some(Record {
                    kind: u16::from_ne_bytes([bytes[16], bytes[17]]),
                    code: u16::from_ne_bytes([bytes[18], bytes[19]]),
                    value: i32::from_ne_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
                    monotonic_ns: self
                        .clock_is_monotonic
                        .then(|| evdev_monotonic_ns(&bytes))
                        .flatten(),
                })),
                Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(_) => Err(io::ErrorKind::InvalidData.into()),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
                Err(error) => Err(error),
            }
        }
    }

    fn evdev_monotonic_ns(bytes: &[u8; 24]) -> Option<u64> {
        let seconds = i64::from_ne_bytes(bytes[0..8].try_into().ok()?);
        let micros = i64::from_ne_bytes(bytes[8..16].try_into().ok()?);
        if seconds < 0 || !(0..1_000_000).contains(&micros) {
            return None;
        }
        u64::try_from(seconds)
            .ok()?
            .checked_mul(1_000_000_000)?
            .checked_add(u64::try_from(micros).ok()?.checked_mul(1_000)?)
    }

    #[cfg(test)]
    pub(super) mod tests {
        use super::*;
        use std::io::Write;
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;

        fn write_record(input: &mut UnixStream, kind: u16, code: u16, value: i32) {
            let mut bytes = [0u8; 24];
            bytes[16..18].copy_from_slice(&kind.to_ne_bytes());
            bytes[18..20].copy_from_slice(&code.to_ne_bytes());
            bytes[20..].copy_from_slice(&value.to_ne_bytes());
            input.write_all(&bytes).unwrap();
        }

        #[test]
        fn first_frame_pointer_boundary_discards_clicks_queued_during_paint() {
            use super::super::{SurfaceInputKind, EV_KEY, EV_SYN, SYN_REPORT};

            let (mut input, reader) = UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let mut pointer = Some(PointerDevice {
                device: File::from(OwnedFd::from(reader)),
                clock_is_monotonic: false,
                state: PointerState::new(20, 12),
            });
            write_record(&mut input, EV_KEY, BTN_LEFT, 1);
            write_record(&mut input, EV_SYN, SYN_REPORT, 0);
            write_record(&mut input, EV_KEY, BTN_LEFT, 0);
            write_record(&mut input, EV_SYN, SYN_REPORT, 0);

            super::super::super::prepare_pointer_for_displayed_frame(&mut pointer, false);
            let pointer = pointer.as_mut().unwrap();
            assert!(pointer.read_report().unwrap().is_none());

            for pressed in [true, false] {
                write_record(&mut input, EV_KEY, BTN_LEFT, i32::from(pressed));
                write_record(&mut input, EV_SYN, SYN_REPORT, 0);
                let report = pointer.read_report().unwrap().unwrap();
                assert!(!report.reset);
                assert_eq!(
                    report.events,
                    [SurfaceInputKind::PointerButton {
                        button: 1,
                        pressed,
                        x: 10,
                        y: 6,
                    }]
                );
            }
        }

        #[test]
        fn first_frame_pointer_boundary_discards_old_wheel_and_incomplete_motion() {
            use super::super::super::prepare_pointer_for_displayed_frame;
            use super::super::{
                SurfaceInputKind, EV_REL, EV_SYN, REL_WHEEL, REL_WHEEL_HI_RES, SYN_REPORT,
            };

            let (mut input, reader) = UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let mut pointer = Some(PointerDevice {
                device: File::from(OwnedFd::from(reader)),
                clock_is_monotonic: false,
                state: PointerState::new(20, 12),
            });
            write_record(&mut input, EV_REL, REL_X, 9);
            write_record(&mut input, EV_REL, REL_WHEEL_HI_RES, 45);
            assert!(pointer.as_mut().unwrap().read_report().unwrap().is_none());

            // Finish the old report while the first frame is painting.
            write_record(&mut input, EV_SYN, SYN_REPORT, 0);
            prepare_pointer_for_displayed_frame(&mut pointer, false);

            write_record(&mut input, EV_REL, REL_X, -2);
            write_record(&mut input, EV_REL, REL_WHEEL, -1);
            write_record(&mut input, EV_REL, REL_WHEEL_HI_RES, -35);
            write_record(&mut input, EV_SYN, SYN_REPORT, 0);
            prepare_pointer_for_displayed_frame(&mut pointer, true);

            let device = pointer.as_mut().unwrap();
            let report = device.read_report().unwrap().unwrap();
            assert!(!report.reset);
            assert_eq!(
                report.events,
                [
                    SurfaceInputKind::PointerMotion { x: 8, y: 6 },
                    SurfaceInputKind::PointerWheel {
                        x: 8,
                        y: 6,
                        horizontal: 0,
                        vertical: -35,
                    },
                ],
            );
            assert!(device.read_report().unwrap().is_none());
        }

        #[cfg(not(feature = "linux-home-app"))]
        #[test]
        fn home_then_selected_app_drain_old_input_before_launch_first_frame_and_return() {
            exercise_two_application_pointer_handoff();
        }

        pub(in super::super::super) fn exercise_two_application_pointer_handoff() {
            use super::super::super::{
                flush_pointer, prepare_pointer_for_displayed_frame, with_application_pointer_route,
                AppPointerRoute,
            };
            use super::super::{SurfaceInputKind, EV_KEY, EV_SYN, SYN_REPORT};
            use nagi_desktop_surface_contract::{
                InputSecurityMode, SurfaceClient, SurfaceClientConfig, SurfaceOwnerBinding,
                SurfaceReady, SurfaceServer,
            };
            use std::collections::VecDeque;
            use std::sync::mpsc::sync_channel;
            use std::time::Duration;
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            enum Surface {
                Home,
                Selected,
            }

            let (mut input, reader) = UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let mut pointer = Some(PointerDevice {
                device: File::from(OwnedFd::from(reader)),
                clock_is_monotonic: false,
                state: PointerState::new(20, 12),
            });
            let mut edge = |pressed| {
                write_record(&mut input, EV_KEY, BTN_LEFT, i32::from(pressed));
                write_record(&mut input, EV_SYN, SYN_REPORT, 0);
            };
            let mut opened = Vec::new();
            edge(true); // Queued on the Desktop before Home launches.
            let open = |app| {
                let next = with_application_pointer_route(&mut pointer, |pointer| {
                    assert!(pointer.as_mut().unwrap().read_report().unwrap().is_none());
                    opened.push(app);

                    edge(true); // Arrives while this app is painting its first frame.
                    prepare_pointer_for_displayed_frame(pointer, false);
                    assert!(pointer.as_mut().unwrap().read_report().unwrap().is_none());

                    edge(true);
                    prepare_pointer_for_displayed_frame(pointer, true);
                    let report = pointer.as_mut().unwrap().read_report().unwrap().unwrap();
                    assert!(!report.reset);
                    let surface_id = (opened.len() + 1) as u64;
                    let ready = SurfaceReady {
                        surface_id,
                        surface_generation: 1,
                        max_width: 20,
                        max_height: 12,
                    };
                    let binding = SurfaceOwnerBinding::new(
                        "home-switch-fixture",
                        surface_id as u32,
                        1,
                        surface_id,
                        1,
                    )
                    .unwrap();
                    let app_name: &[u8] = match app {
                        Surface::Home => b"org.nagi.home",
                        Surface::Selected => b"org.nagi.notes",
                    };
                    let config = SurfaceClientConfig {
                        app_id: nagi_sdk::AppId::from_identifier(app_name),
                        desktop_id: nagi_sdk::AppId::from_identifier(b"org.nagi.desktop"),
                        correlation_id: ready.correlation_id(),
                    };
                    let (desktop_wire, app_wire) = UnixStream::pair().unwrap();
                    app_wire
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut server =
                        SurfaceServer::new(desktop_wire, binding, config, ready).unwrap();
                    let mut client = SurfaceClient::new(app_wire, config);
                    server.initialize().unwrap();
                    server.focus(1).unwrap();
                    client.initialize().unwrap();

                    let (sender, receiver) = sync_channel(4);
                    let mut pending = VecDeque::from(
                        report
                            .events
                            .into_iter()
                            .zip(report.event_monotonic_ns)
                            .map(|(kind, input_monotonic_ns)| {
                                super::super::super::SurfaceDispatchInput {
                                    kind,
                                    input_monotonic_ns,
                                }
                            })
                            .collect::<Vec<_>>(),
                    );
                    assert!(flush_pointer(&mut pending, &sender).unwrap());
                    let mut route = AppPointerRoute::default();
                    for raw in receiver.try_iter() {
                        if let Some(event) = route.route(raw.kind, Some((20, 12))) {
                            assert!(server
                                .dispatch_input(InputSecurityMode::Ordinary, event)
                                .unwrap());
                        }
                    }
                    drop(server);

                    let received = client.receive_input_event().unwrap().unwrap();
                    assert_eq!(received.surface_id, surface_id);
                    assert_eq!(
                        received.kind,
                        SurfaceInputKind::PointerButton {
                            button: 1,
                            pressed: true,
                            x: 10,
                            y: 6,
                        }
                    );
                    assert!(client.receive_input_event().unwrap().is_none());

                    // Release queued before the old surface returns.
                    edge(false);
                    Ok::<_, ()>((app == Surface::Home).then_some(Surface::Selected))
                })?;
                assert!(pointer.as_mut().unwrap().read_report().unwrap().is_none());
                if next.is_some() {
                    edge(true); // Queued between Home and the selected launch.
                }
                Ok::<_, ()>(next)
            };
            #[cfg(feature = "linux-home-app")]
            super::super::super::home_owner::launching::open_in_turn(Surface::Home, open).unwrap();
            #[cfg(not(feature = "linux-home-app"))]
            {
                // This also exercises both input boundaries in the default
                // Desktop pointer Host job, which does not build Home.
                let mut open = open;
                let selected = open(Surface::Home).unwrap().unwrap();
                assert_eq!(open(selected), Ok(None));
            }
            assert_eq!(opened, [Surface::Home, Surface::Selected]);
        }

        #[test]
        fn pointer_route_disables_input_when_its_pending_report_budget_is_exhausted() {
            use super::super::super::with_application_pointer_route;

            let (mut input, reader) = UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let mut pointer = Some(PointerDevice {
                device: File::from(OwnedFd::from(reader)),
                clock_is_monotonic: false,
                state: PointerState::new(20, 12),
            });
            // Write the SYN_REPORT records together so the Unix stream cannot
            // fill its send buffer with one allocation per record.
            let queued_reports = [0; 24 * (4 * MAX_RECORDS + 1)];
            input.write_all(&queued_reports).unwrap();

            let opened = with_application_pointer_route(&mut pointer, |route| {
                assert!(
                    route.is_none(),
                    "a launch inherited a device whose old input could not drain"
                );
                Ok::<_, ()>(true)
            });
            assert_eq!(opened, Ok(true));
            assert!(pointer.is_none());
        }

        #[test]
        fn a_refused_launch_discards_old_clicks_before_the_desktop_can_receive_input() {
            use super::super::super::with_application_pointer_route;
            use super::super::{SurfaceInputKind, EV_KEY, EV_REL, EV_SYN, SYN_REPORT};

            let (mut input, reader) = UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let mut pointer = Some(PointerDevice {
                device: File::from(OwnedFd::from(reader)),
                clock_is_monotonic: false,
                state: PointerState::new(20, 12),
            });
            let refused = with_application_pointer_route(&mut pointer, |_| {
                write_record(&mut input, EV_KEY, BTN_LEFT, 1);
                write_record(&mut input, EV_SYN, SYN_REPORT, 0);
                write_record(&mut input, EV_REL, REL_X, 5);
                Ok::<Option<()>, ()>(None)
            });

            assert_eq!(refused, Ok(None));
            let pointer = pointer.as_mut().unwrap();
            assert!(pointer.read_report().unwrap().is_none());
            write_record(&mut input, EV_KEY, BTN_LEFT, 1);
            write_record(&mut input, EV_SYN, SYN_REPORT, 0);
            let report = pointer.read_report().unwrap().unwrap();
            assert!(!report.reset);
            assert_eq!(
                report.events,
                [SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    x: 10,
                    y: 6,
                }]
            );
        }

        #[test]
        fn returning_from_an_app_releases_a_pointer_that_disconnected_during_the_launch() {
            use super::super::super::with_application_pointer_route;

            let (mut input, reader) = UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let mut pointer = Some(PointerDevice {
                device: File::from(OwnedFd::from(reader)),
                clock_is_monotonic: false,
                state: PointerState::new(20, 12),
            });

            let chosen = with_application_pointer_route(&mut pointer, |route| {
                assert!(route.is_some());
                // A device can disappear with an unfinished report still in flight.
                write_record(&mut input, super::super::EV_REL, REL_X, 5);
                drop(input);
                Ok::<_, ()>(Some("selected app"))
            });
            assert_eq!(chosen, Ok(Some("selected app")));
            assert!(
                pointer.is_none(),
                "the next surface would inherit a disconnected device"
            );

            let next = with_application_pointer_route(&mut pointer, |route| {
                assert!(route.is_none());
                Ok::<_, ()>(())
            });
            assert_eq!(next, Ok(()));
        }

        #[test]
        fn nonblocking_reader_waits_for_the_linux_report_delimiter() {
            let (mut input, reader) = UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let mut pointer = PointerDevice {
                device: File::from(OwnedFd::from(reader)),
                clock_is_monotonic: false,
                state: PointerState::new(20, 12),
            };
            assert!(pointer.read_report().unwrap().is_none());
            write_record(&mut input, super::super::EV_REL, REL_X, 3);
            assert!(pointer.read_report().unwrap().is_none());
            write_record(
                &mut input,
                super::super::EV_SYN,
                super::super::SYN_REPORT,
                0,
            );
            let report = pointer.read_report().unwrap().unwrap();
            assert_eq!(
                report.events,
                [super::super::SurfaceInputKind::PointerMotion { x: 13, y: 6 }]
            );
        }
    }

    fn trusted(metadata: &fs::Metadata) -> bool {
        metadata.file_type().is_char_device() && metadata.uid() == 0 && metadata.gid() == 0
    }

    fn supported(device: &File) -> bool {
        fn bits<const N: usize>(device: &File, event: libc::c_ulong, bitmap: &mut [u8; N]) -> bool {
            let request = (2 << 30)
                | ((N as libc::c_ulong) << 16)
                | (b'E' as libc::c_ulong) << 8
                | (0x20 + event);
            // SAFETY: the read ioctl receives exactly N writable bitmap bytes.
            unsafe { libc::ioctl(device.as_raw_fd(), request as _, bitmap.as_mut_ptr()) >= 0 }
        }
        fn bit(bitmap: &[u8], code: u16) -> bool {
            bitmap[usize::from(code / 8)] & (1 << (code % 8)) != 0
        }
        let mut axes = [0; 2];
        let mut keys = [0; 96];
        bits(device, 2, &mut axes)
            && bit(&axes, REL_X)
            && bit(&axes, REL_Y)
            && bits(device, 1, &mut keys)
            && bit(&keys, BTN_LEFT)
    }
}

#[cfg(all(target_os = "linux", test, feature = "linux-home-app"))]
pub(super) use linux::tests::exercise_two_application_pointer_handoff;
#[cfg(target_os = "linux")]
pub(super) use linux::PointerDevice;

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: u16, code: u16, value: i32) -> Record {
        Record {
            kind,
            code,
            value,
            monotonic_ns: None,
        }
    }

    fn record_at(kind: u16, code: u16, value: i32, monotonic_ns: u64) -> Record {
        Record {
            kind,
            code,
            value,
            monotonic_ns: Some(monotonic_ns),
        }
    }

    #[test]
    fn coalesced_motion_keeps_the_origin_timestamp_of_the_published_event() {
        let mut pointer = PointerState::new(20, 12);
        pointer.push(record_at(EV_REL, REL_X, 1, 100));
        pointer.push(record_at(EV_REL, REL_Y, 1, 200));
        let report = pointer.push(record(EV_SYN, SYN_REPORT, 0)).unwrap();

        assert_eq!(report.events.len(), 1);
        assert_eq!(report.event_monotonic_ns, [Some(200)]);
    }

    #[test]
    fn reports_bound_motion_keep_button_order_and_prefer_high_res_per_axis() {
        let mut pointer = PointerState::new(20, 12);
        for event in [
            record(EV_REL, REL_X, i32::MAX),
            record(EV_KEY, BTN_LEFT, 1),
            record(EV_REL, REL_Y, i32::MIN),
            record(EV_REL, REL_WHEEL, 1),
            record(EV_REL, REL_WHEEL_HI_RES, 30),
            record(EV_REL, REL_HWHEEL, -1),
            record(EV_KEY, BTN_LEFT, 0),
        ] {
            assert!(pointer.push(event).is_none());
        }
        let report = pointer.push(record(EV_SYN, SYN_REPORT, 0)).unwrap();
        assert!(!report.reset);
        assert_eq!(
            report.events,
            [
                SurfaceInputKind::PointerMotion { x: 19, y: 6 },
                SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: true,
                    x: 19,
                    y: 6
                },
                SurfaceInputKind::PointerMotion { x: 19, y: 0 },
                SurfaceInputKind::PointerWheel {
                    x: 19,
                    y: 0,
                    horizontal: 0,
                    vertical: 30
                },
                SurfaceInputKind::PointerWheel {
                    x: 19,
                    y: 0,
                    horizontal: -120,
                    vertical: 0
                },
                SurfaceInputKind::PointerButton {
                    button: 1,
                    pressed: false,
                    x: 19,
                    y: 0
                },
            ]
        );
    }

    #[test]
    fn loss_discards_an_incomplete_report_and_releases_old_buttons_once() {
        let mut pointer = PointerState::new(20, 12);
        pointer.push(record(EV_KEY, BTN_LEFT, 1));
        pointer.push(record(EV_SYN, SYN_REPORT, 0));
        pointer.push(record(EV_REL, REL_X, 5));
        pointer.push(record(EV_SYN, SYN_DROPPED, 0));
        pointer.push(record(EV_KEY, BTN_LEFT, 1));
        let report = pointer.push(record(EV_SYN, SYN_REPORT, 0)).unwrap();
        assert!(report.reset);
        assert_eq!(
            report.events,
            [SurfaceInputKind::PointerButton {
                button: 1,
                pressed: false,
                x: 10,
                y: 6
            },]
        );
        assert!(pointer
            .push(record(EV_SYN, SYN_REPORT, 0))
            .unwrap()
            .events
            .is_empty());
    }

    #[test]
    fn oversized_reports_reset_instead_of_publishing_partial_input() {
        let mut pointer = PointerState::new(20, 12);
        for _ in 0..=MAX_RECORDS {
            assert!(pointer.push(record(EV_REL, REL_X, 1)).is_none());
        }
        let report = pointer.push(record(EV_SYN, SYN_REPORT, 0)).unwrap();
        assert!(report.reset);
        assert!(report.events.is_empty());
    }
}
