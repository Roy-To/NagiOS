use super::*;
use smithay::{
    backend::input::{Axis, AxisSource},
    input::pointer::AxisFrame,
};
use wl_pointer::{Axis as Direction, AxisSource as Source, Event, WlPointer};

#[derive(Debug, PartialEq)]
enum Scroll {
    Source(Source),
    Discrete(Direction, i32),
    Value(u32, Direction, f64),
    Stop(u32, Direction),
    Frame,
}

// Observe the v5 wire events without changing the normal pointer's focus state.
impl Dispatch<WlPointer, mpsc::Sender<Scroll>> for App {
    fn event(
        _: &mut Self,
        _: &WlPointer,
        event: Event,
        tx: &mpsc::Sender<Scroll>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let event = match event {
            Event::AxisSource { axis_source } => Scroll::Source(axis_source.into_result().unwrap()),
            Event::AxisDiscrete { axis, discrete } => {
                Scroll::Discrete(axis.into_result().unwrap(), discrete)
            }
            Event::Axis { time, axis, value } => {
                Scroll::Value(time, axis.into_result().unwrap(), value)
            }
            Event::AxisStop { time, axis } => Scroll::Stop(time, axis.into_result().unwrap()),
            Event::Frame => Scroll::Frame,
            Event::Enter { .. } | Event::Leave { .. } => return,
            other => panic!("unexpected pointer event: {other:?}"),
        };
        tx.send(event).unwrap();
    }
}

#[test]
fn v5_pointer_groups_wheel_steps_and_two_axis_finger_stops_by_frame() {
    use Direction::{HorizontalScroll as H, VerticalScroll as V};

    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let seat = session.app.clipboard.seat.as_ref().unwrap();
    let (tx, rx) = mpsc::channel::<Scroll>();
    let pointer = seat.get_pointer(&session.queue.handle(), tx);
    assert_eq!(pointer.version(), 5);
    session.exchange();
    let events = || rx.try_iter().collect::<Vec<_>>();
    let scroll = |session: &mut Session, frame| {
        session.pointer.axis(&mut session.host, frame);
        session.pointer.frame(&mut session.host);
    };
    let wheel = |time| {
        AxisFrame::new(time)
            .source(AxisSource::WheelTilt)
            .v120(Axis::Horizontal, -240)
            .value(Axis::Horizontal, -12.0)
    };

    scroll(&mut session, wheel(5));
    session.exchange();
    assert!(events().is_empty());
    session.focus(Some(&window), 1);
    assert_eq!(events(), [Scroll::Frame]); // End of enter.

    // Send three complete frames before the next client dispatch.
    scroll(&mut session, wheel(10));
    scroll(
        &mut session,
        AxisFrame::new(11)
            .source(AxisSource::Finger)
            .value(Axis::Horizontal, 2.5)
            .value(Axis::Vertical, -1.25),
    );
    scroll(
        &mut session,
        AxisFrame::new(12)
            .source(AxisSource::Finger)
            .stop(Axis::Horizontal)
            .stop(Axis::Vertical),
    );
    session.exchange();
    assert_eq!(
        events(),
        [
            // WheelTilt and axis_value120 are unavailable to this v5 client.
            Scroll::Source(Source::Wheel),
            Scroll::Discrete(H, -2),
            Scroll::Value(10, H, -12.0),
            Scroll::Frame,
            Scroll::Source(Source::Finger),
            Scroll::Value(11, H, 2.5),
            Scroll::Value(11, V, -1.25),
            Scroll::Frame,
            Scroll::Source(Source::Finger),
            Scroll::Stop(12, H),
            Scroll::Stop(12, V),
            Scroll::Frame,
        ]
    );
    session.assert_focus(Some(&window));
    session.focus(None, 3);
    assert_eq!(events(), [Scroll::Frame]); // End of leave.
    scroll(&mut session, wheel(13));
    session.exchange();
    assert!(events().is_empty());

    pointer.release();
    session.destroy(window, buffer);
}
