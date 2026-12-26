use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use servo::{
    DevicePoint, InputEvent, MouseButton, MouseButtonAction, MouseButtonEvent, MouseMoveEvent,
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

fn load_fixture(url: Url) -> Result<Fixture, String> {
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
    let servo = ServoBuilder::default().build();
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

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_network_broker_contract::{Binding, Connected, Error, Request};
    use std::io::{self, BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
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

    fn provide_fixture_connection() -> thread::JoinHandle<io::Result<()>> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback HTTP fixture");
        let client = TcpStream::connect(listener.local_addr().unwrap()).expect("supplied TCP");
        let (mut server, _) = listener.accept().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();

        let connection = Mutex::new(Some(client));
        let provider = Arc::new(move |host: &str, port: u16| {
            if host != BROKER_HOST || port != BROKER_PORT {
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

        thread::spawn(move || {
            let mut request = BufReader::new(&server);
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
                server,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            )
        })
    }

    #[test]
    fn renders_one_html_frame_into_memory_and_delivers_a_click() {
        let server = provide_fixture_connection();
        let url = Url::parse(&format!("http://{BROKER_HOST}:{BROKER_PORT}/fixture")).unwrap();
        let fixture = load_fixture(url).expect("Servo fixture");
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
            .expect("fixture HTTP thread")
            .expect("served over supplied TCP");
    }
}
