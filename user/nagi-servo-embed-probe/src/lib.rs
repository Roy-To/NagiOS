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

fn load_fixture() -> Result<Fixture, String> {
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
        .url(Url::parse(FIXTURE).expect("valid local fixture"))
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

    #[test]
    fn renders_one_html_frame_into_memory_and_delivers_a_click() {
        let fixture = load_fixture().expect("Servo fixture");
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
    }
}
