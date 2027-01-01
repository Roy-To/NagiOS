use std::io;
use std::os::unix::net::UnixStream;

use nagi_desktop_surface_contract::{
    DEVELOPMENT_SERVO_SURFACE_IDENTIFIER, SurfaceClient, SurfaceClientError,
};

type FixedFrame = (u16, u16, Vec<u8>);

pub(super) fn run(
    stream: UnixStream,
    render: impl FnOnce() -> Result<FixedFrame, Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut client, _) =
        SurfaceClient::from_inherited_stream(stream, DEVELOPMENT_SERVO_SURFACE_IDENTIFIER)
            .map_err(surface_io_error)?;
    let (width, height, pixels) = render()?;
    client
        .present_frame(width, height, &pixels)
        .map_err(surface_io_error)?;
    // The fixed page does not consume input. C2 owns focus and closes the
    // channel when the user leaves or when the owning Session ends.
    while client
        .receive_input_event()
        .map_err(surface_io_error)?
        .is_some()
    {}
    Ok(())
}

fn surface_io_error(error: SurfaceClientError) -> io::Error {
    io::Error::other(format!("development Servo surface: {error:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_desktop_surface_contract::{
        DESKTOP_SURFACE_APP_ID, DEVELOPMENT_SERVO_SURFACE_APP_ID, InputSecurityMode,
        SurfaceClientConfig, SurfaceInputKind, SurfaceOwnerBinding, SurfaceReady, SurfaceServer,
    };
    use std::sync::mpsc;
    use std::time::Duration;

    fn server(stream: UnixStream, servo_route: bool) -> SurfaceServer {
        let assignment = SurfaceReady {
            surface_id: 3,
            surface_generation: 5,
            max_width: 64,
            max_height: 32,
        };
        SurfaceServer::new(
            stream,
            SurfaceOwnerBinding::new("session_epoch.41_surface_test", 41, 9, 3, 5).unwrap(),
            SurfaceClientConfig {
                app_id: if servo_route {
                    DEVELOPMENT_SERVO_SURFACE_APP_ID
                } else {
                    DESKTOP_SURFACE_APP_ID
                },
                desktop_id: DESKTOP_SURFACE_APP_ID,
                correlation_id: assignment.correlation_id(),
            },
            assignment,
        )
        .unwrap()
    }

    #[test]
    fn fixed_frame_stays_live_until_desktop_revokes_the_channel() {
        let (app, desktop) = UnixStream::pair().unwrap();
        desktop
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            done_tx
                .send(run(app, || Ok((2, 1, vec![0x41; 8]))).is_ok())
                .unwrap();
        });
        let mut server = server(desktop, true);
        server.initialize().unwrap();
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(false));
        assert_eq!(server.receive_frame().unwrap(), Some(true));
        let frame = server.presented_frame().unwrap();
        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(frame.pixels, [0x41; 8]);

        server.focus(1).unwrap();
        assert!(
            server
                .dispatch_input(
                    InputSecurityMode::Ordinary,
                    SurfaceInputKind::Key {
                        code: 30,
                        pressed: true
                    },
                )
                .unwrap()
        );
        assert_eq!(
            done_rx.recv_timeout(Duration::from_millis(50)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        server.revoke().unwrap();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(3)), Ok(true));
        worker.join().unwrap();
    }

    #[test]
    fn wrong_desktop_route_is_rejected_before_rendering() {
        let (app, desktop) = UnixStream::pair().unwrap();
        let mut server = server(desktop, false);
        server.initialize().unwrap();
        assert!(run(app, || panic!("unexpected render for a foreign surface")).is_err());
    }
}
