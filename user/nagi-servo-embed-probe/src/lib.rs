use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use servo::{
    RenderingContext, RgbaImage, Servo, ServoBuilder, SoftwareRenderingContext, WebView,
    WebViewBuilder, WebViewDelegate,
};
use url::Url;

const WIDTH: u32 = 64;
const HEIGHT: u32 = 32;
const FIXTURE: &str = r#"data:text/html,<body%20style='margin:0;background:rgb(0,128,0)'><div%20style='width:32px;height:32px;background:rgb(255,0,0)'%20onclick="this.style.background='rgb(0,0,255)'"></div>"#;

#[derive(Default)]
struct FrameReady(Cell<bool>);

impl WebViewDelegate for FrameReady {
    fn notify_new_frame_ready(&self, _: WebView) {
        self.0.set(true);
    }
}

struct Fixture {
    servo: Servo,
    webview: WebView,
    surface: Rc<SoftwareRenderingContext>,
    frame_ready: Rc<FrameReady>,
}

fn load_fixture(url: Url, certificate_path: Option<String>) -> Result<Fixture, String> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| "could not install the TLS provider".to_owned())?;
    let surface = Rc::new(
        SoftwareRenderingContext::new(PhysicalSize::new(WIDTH, HEIGHT))
            .map_err(|error| format!("could not create the CPU surface: {error:?}"))?,
    );
    surface
        .make_current()
        .map_err(|error| format!("could not make the CPU surface current: {error:?}"))?;
    let servo = ServoBuilder::default()
        .opts(servo::Opts {
            certificate_path,
            ..Default::default()
        })
        .build();
    let frame_ready = Rc::new(FrameReady::default());
    let webview = WebViewBuilder::new(&servo, surface.clone())
        .url(url)
        .delegate(frame_ready.clone())
        .build();
    Ok(Fixture {
        servo,
        webview,
        surface,
        frame_ready,
    })
}

fn capture_frame(fixture: &Fixture) -> Result<RgbaImage, String> {
    let captured = Rc::new(RefCell::new(None));
    let result = Rc::clone(&captured);
    fixture.webview.take_screenshot(None, move |image| {
        *result.borrow_mut() = Some(image.map_err(|error| format!("screenshot failed: {error:?}")));
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        fixture.servo.spin_event_loop();
        if fixture.frame_ready.0.replace(false) {
            fixture.webview.paint();
            fixture.surface.present();
        }
        if let Some(image) = captured.borrow_mut().take() {
            return image;
        }
        thread::sleep(Duration::from_millis(5));
    }
    Err("Servo did not deliver the fixture frame within 20 seconds".into())
}

/// Render the built-in offline page and write one RGBA PAM frame.
pub fn write_fixed_page_frame(output: impl Write) -> Result<(), Box<dyn std::error::Error>> {
    let frame = capture_fixed_page()?;
    write_pam_frame(output, &frame)?;
    Ok(())
}

/// Render the same fixed offline page for the development Desktop worker.
pub fn capture_fixed_page() -> Result<RgbaImage, Box<dyn std::error::Error>> {
    servo::set_embedder_tcp_provider(std::sync::Arc::new(|_, _| {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    }))
    .map_err(|_| "could not install the offline Servo connection provider")?;
    let fixture = load_fixture(Url::parse(FIXTURE)?, None)?;
    let frame = capture_frame(&fixture)?;
    if frame.dimensions() != (WIDTH, HEIGHT) {
        return Err("unexpected Servo fixture dimensions".into());
    }
    Ok(frame)
}

fn write_pam_frame(mut output: impl Write, frame: &RgbaImage) -> io::Result<()> {
    let (width, height) = frame.dimensions();
    if (width, height) != (WIDTH, HEIGHT) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected Servo fixture dimensions",
        ));
    }
    write!(
        output,
        "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
    )?;
    output.write_all(frame.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_network_broker_contract::{Binding, Connected, Error, Request};
    use rustls::AlertDescription;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    use servo::{
        DevicePoint, InputEvent, MouseButton, MouseButtonAction, MouseButtonEvent, MouseMoveEvent,
    };
    use std::fs::OpenOptions;
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    const BROKER_HOST: &str = "nagi-servo-probe.invalid";
    const BROKER_PORT: u16 = 18080;
    const ADDRESS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
    const BINDING: Binding = Binding {
        peer: 1,
        session: 2,
        profile: 3,
        grant: 4,
        lease: 5,
    };

    fn provide_fixture_connection(
        fixture_host: &'static str,
        tls: Option<Arc<rustls::ServerConfig>>,
        expected_alert: Option<AlertDescription>,
    ) -> thread::JoinHandle<io::Result<()>> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback HTTP fixture");
        let client = TcpStream::connect(listener.local_addr().unwrap()).expect("supplied TCP");
        let (server, _) = listener.accept().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();

        let connection = Mutex::new(Some(client));
        let provider = Arc::new(move |host: &str, port: u16| {
            if host != fixture_host || port != BROKER_PORT {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            nagi_servo_broker_fixture::connect(
                Request { host, port },
                BINDING,
                || BINDING,
                || Ok(vec![ADDRESS]),
                |endpoint| {
                    let stream = connection
                        .lock()
                        .unwrap()
                        .take()
                        .ok_or(Error::EndpointMismatch)?;
                    Ok(Connected { endpoint, stream })
                },
            )
            .map_err(|error| io::Error::other(format!("broker fixture rejected: {error:?}")))
        });
        assert!(servo::set_embedder_tcp_provider(provider).is_ok());

        thread::spawn(move || match tls {
            Some(config) => {
                let session = rustls::ServerConnection::new(config).map_err(io::Error::other)?;
                let mut stream = rustls::StreamOwned::new(session, server);
                if let Some(expected) = expected_alert {
                    return observe_certificate_rejection(&mut stream, expected);
                }
                serve_page(&mut stream)?;
                stream.conn.send_close_notify();
                stream.flush()
            }
            None => {
                let mut stream = server;
                serve_page(&mut stream)
            }
        })
    }

    fn observe_certificate_rejection(
        stream: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
        expected: AlertDescription,
    ) -> io::Result<()> {
        // A timeout or disconnected stream is not a certificate rejection.
        while stream.conn.is_handshaking() {
            if let Err(error) = stream.conn.complete_io(&mut stream.sock) {
                let cause = error
                    .get_ref()
                    .and_then(|cause| cause.downcast_ref::<rustls::Error>());
                return match cause {
                    Some(rustls::Error::AlertReceived(actual)) if *actual == expected => Ok(()),
                    _ => Err(io::Error::other(format!(
                        "expected TLS alert {expected:?}: {error}"
                    ))),
                };
            }
        }
        Err(io::Error::other(
            "Servo accepted the invalid test certificate",
        ))
    }

    fn serve_page(stream: &mut (impl Read + Write)) -> io::Result<()> {
        let mut request = BufReader::new(&mut *stream);
        let mut line = String::new();
        request.read_line(&mut line)?;
        assert_eq!(line, "GET /fixture HTTP/1.1\r\n");
        loop {
            line.clear();
            if request.read_line(&mut line)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if line == "\r\n" {
                break;
            }
        }
        let page = FIXTURE
            .strip_prefix("data:text/html,")
            .unwrap()
            .replace("%20", " ");
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        )
    }

    fn export_frame(path: &Path, frame: &RgbaImage) -> io::Result<()> {
        let mut output = OpenOptions::new().write(true).create_new(true).open(path)?;
        write_pam_frame(&mut output, frame)?;
        output.sync_all()
    }

    #[test]
    fn fixed_page_pam_writes_exactly_one_bounded_frame() {
        let expected_header =
            b"P7\nWIDTH 64\nHEIGHT 32\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n";
        let mut output = Vec::new();
        let wrong = RgbaImage::new(WIDTH + 1, HEIGHT);
        assert_eq!(
            write_pam_frame(&mut output, &wrong).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
        );
        assert!(output.is_empty());
        let exact = RgbaImage::new(WIDTH, HEIGHT);
        write_pam_frame(&mut output, &exact).unwrap();
        assert_eq!(&output[..expected_header.len()], expected_header);
        assert_eq!(&output[expected_header.len()..], exact.as_raw());
    }

    #[test]
    fn verifies_the_brokered_fixture() {
        let trust_root = match std::env::var("NAGI_SERVO_TEST_CA") {
            Ok(path) => Some(path),
            Err(std::env::VarError::NotPresent) => None,
            Err(error) => panic!("invalid TLS fixture trust-root path: {error}"),
        };
        let scenario = match std::env::var("NAGI_SERVO_TEST_SCENARIO") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(error) => panic!("invalid TLS fixture scenario: {error}"),
        };
        assert_eq!(
            trust_root.is_some(),
            scenario.is_some(),
            "HTTPS fixture scenario and trust-root path must be set together"
        );
        let output_path = std::env::var_os("NAGI_SERVO_TEST_FRAME");
        assert!(
            output_path.is_none() || scenario.as_deref() == Some("trusted"),
            "frame export requires the trusted HTTPS fixture"
        );
        let tls = trust_root.as_ref().map(|_| {
            let cert = CertificateDer::from_pem_file(
                std::env::var_os("NAGI_SERVO_TEST_CERT").expect("TLS fixture certificate"),
            )
            .expect("parse TLS fixture certificate");
            let key = PrivateKeyDer::from_pem_file(
                std::env::var_os("NAGI_SERVO_TEST_KEY").expect("TLS fixture key"),
            )
            .expect("parse TLS fixture key");
            let config = rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .expect("TLS fixture protocols")
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .expect("TLS fixture identity");
            Arc::new(config)
        });
        let (fixture_host, expected_alert) = match scenario.as_deref() {
            None | Some("trusted") => (BROKER_HOST, None),
            Some("wrong-name") => (
                "wrong-servo-name.invalid",
                Some(AlertDescription::BadCertificate),
            ),
            Some("untrusted") => (BROKER_HOST, Some(AlertDescription::UnknownCA)),
            Some("expired") => (BROKER_HOST, Some(AlertDescription::CertificateExpired)),
            Some(other) => panic!("unknown Servo TLS fixture scenario: {other:?}"),
        };
        let scheme = if tls.is_some() { "https" } else { "http" };
        let server = provide_fixture_connection(fixture_host, tls, expected_alert);
        let url = Url::parse(&format!("{scheme}://{fixture_host}:{BROKER_PORT}/fixture")).unwrap();
        let fixture = load_fixture(url, trust_root).expect("Servo fixture");
        if expected_alert.is_some() {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !server.is_finished() {
                assert!(
                    Instant::now() < deadline,
                    "Servo did not reject the TLS fixture"
                );
                fixture.servo.spin_event_loop();
                thread::sleep(Duration::from_millis(5));
            }
            server
                .join()
                .expect("fixture server thread")
                .expect("TLS rejection");
            return;
        }
        let webview = &fixture.webview;
        let frame = capture_frame(&fixture).expect("Servo screenshot");
        assert_eq!(frame.dimensions(), (WIDTH, HEIGHT));
        assert_eq!(frame.get_pixel(16, 16).0, [255, 0, 0, 255]);
        assert_eq!(frame.get_pixel(48, 16).0, [0, 128, 0, 255]);

        let point = DevicePoint::new(16.0, 16.0).into();
        webview.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(point)));
        for action in [MouseButtonAction::Down, MouseButtonAction::Up] {
            webview.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                action,
                MouseButton::Primary,
                point,
            )));
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let frame = capture_frame(&fixture).expect("post-click screenshot");
            assert_eq!(frame.get_pixel(48, 16).0, [0, 128, 0, 255]);
            if frame.get_pixel(16, 16).0 == [0, 0, 255, 255] {
                break;
            }
            assert!(Instant::now() < deadline, "Servo did not apply the click");
        }
        server
            .join()
            .expect("fixture server thread")
            .expect("served over supplied TCP");
        if let Some(path) = output_path {
            export_frame(Path::new(&path), &frame).expect("export trusted HTTPS fixture frame");
        }
    }
}
