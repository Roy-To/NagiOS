use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use servo::{
    RenderingContext, RgbaImage, ServoBuilder, SoftwareRenderingContext, WebView, WebViewBuilder,
    WebViewDelegate,
};
use url::Url;

const WIDTH: u32 = 64;
const HEIGHT: u32 = 32;
const FIXTURE: &str = "data:text/html,<body%20style='margin:0;background:rgb(0,128,0)'><div%20style='width:32px;height:32px;background:rgb(255,0,0)'></div>";

#[derive(Default)]
struct FrameReady(Cell<bool>);

impl WebViewDelegate for FrameReady {
    fn notify_new_frame_ready(&self, _: WebView) {
        self.0.set(true);
    }
}

fn capture_fixture() -> Result<RgbaImage, String> {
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
    let captured = Rc::new(RefCell::new(None));
    let result = Rc::clone(&captured);
    webview.take_screenshot(None, move |image| {
        *result.borrow_mut() = Some(image.map_err(|error| format!("screenshot failed: {error:?}")));
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        servo.spin_event_loop();
        if frame_ready.0.replace(false) {
            webview.paint();
            surface.present();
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
    fn renders_one_html_frame_into_memory() {
        let frame = capture_fixture().expect("Servo screenshot");
        assert_eq!(frame.dimensions(), (WIDTH, HEIGHT));
        assert_eq!(frame.get_pixel(16, 16).0, [255, 0, 0, 255]);
        assert_eq!(frame.get_pixel(48, 16).0, [0, 128, 0, 255]);
    }
}
