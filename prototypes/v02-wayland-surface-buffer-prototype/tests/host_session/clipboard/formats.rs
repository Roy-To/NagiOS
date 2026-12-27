use super::*;

const HTML: &str = "text/html";
const MARKUP: &str = "<p>synthetic · 合成</p>\n";

struct RichText;

impl Dispatch<wl_data_source::WlDataSource, RichText> for App {
    fn event(
        app: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &RichText,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let body = match mime_type.as_str() {
                    MIME => TEXT,
                    HTML => MARKUP,
                    other => panic!("unadvertised format {other}"),
                };
                std::fs::File::from(fd).write_all(body.as_bytes()).unwrap();
                app.clipboard.sent.push(source.clone());
            }
            wl_data_source::Event::Cancelled => app.clipboard.cancelled.push(source.clone()),
            _ => {}
        }
    }
}

#[test]
fn one_offer_routes_each_format_to_its_own_reader() {
    let mut session = connect();
    let window = session.open();
    let buffer = session.map(&window);
    let q = session.queue.handle();
    let clipboard = &session.app.clipboard;
    let manager = clipboard.manager.as_ref().unwrap();
    let device = manager.get_data_device(clipboard.seat.as_ref().unwrap(), &q, ());
    let source = manager.create_data_source(&q, RichText);
    source.offer(MIME.into());
    source.offer(HTML.into());
    session.exchange();
    session.focus(Some(&window), 1);
    device.set_selection(Some(&source), 1);
    session.exchange();

    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.formats, [MIME, HTML]);
    let [None, Some(offer)] = clipboard.selections.as_slice() else {
        panic!("expected one offer after the initial empty selection");
    };
    let offer = offer.clone();
    assert!(clipboard.sent.is_empty());

    // Queue both requests in reverse advertisement order before dispatch.
    let [html, plain] = [HTML, MIME].map(|format| {
        let (reader, writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        offer.receive(format.into(), writer.as_fd());
        reader
    });
    session.exchange();
    assert_eq!(std::io::read_to_string(html).unwrap(), MARKUP);
    assert_eq!(std::io::read_to_string(plain).unwrap(), TEXT);
    assert_eq!(session.app.clipboard.sent, [source.clone(), source.clone()]);
    assert!(session.app.clipboard.cancelled.is_empty());

    device.set_selection(None, 1);
    session.exchange();
    let clipboard = &session.app.clipboard;
    assert_eq!(clipboard.cancelled, std::slice::from_ref(&source));
    assert_eq!(clipboard.selections, [None, Some(offer.clone()), None]);
    offer.destroy();
    source.destroy();
    device.release();
    session.focus(None, 3);
    session.destroy(window, buffer);
}
