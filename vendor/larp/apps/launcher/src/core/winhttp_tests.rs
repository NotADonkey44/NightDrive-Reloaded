// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::{download::CANCELLED, net::Net};
use super::*;
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::Arc,
};

#[derive(Default)]
struct Collected {
    head: ResponseHead,
    body: Vec<u8>,
    ready: Option<Sender<()>>,
}

impl ResponseSink for Collected {
    fn head(&mut self, head: &ResponseHead) -> Result<(), String> {
        self.head = head.clone();
        Ok(())
    }

    fn chunk(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.body.extend_from_slice(bytes);
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
        Ok(())
    }
}

fn serve(
    mut reply: impl FnMut(&mut TcpStream, &Sender<()>) -> std::io::Result<()> + Send + 'static,
) -> Result<(SocketAddr, Receiver<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let (ready, received) = channel();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else {
                break;
            };
            if reply(&mut stream, &ready).is_err() {
                break;
            }
            open.push(stream);
        }
    });
    Ok((address, received))
}

fn request(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut request = Vec::new();
    let mut byte = [0];
    while !request.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte)? == 0 {
            break;
        }
        request.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&request).into_owned())
}

fn cancel_once(url: &str, ready: &Receiver<()>, sink_ready: Option<Sender<()>>) -> Result<()> {
    let cancel = Arc::new(AtomicBool::new(false));
    let (done, completed) = channel();
    let url = url.to_owned();
    let token = cancel.clone();
    let worker = std::thread::spawn(move || {
        let mut sink = Collected {
            ready: sink_ready,
            ..Default::default()
        };
        let result = Net::new(true).stream(&url, &[], &mut sink, &token);
        let _ = done.send(result);
    });

    ready
        .recv_timeout(Duration::from_secs(5))
        .context("The transfer did not reach the expected stage")?;
    cancel.store(true, Ordering::Relaxed);
    let result = completed
        .recv_timeout(Duration::from_secs(5))
        .context("WinHTTP did not complete cancellation")?;
    let error = result.expect_err("The transfer should be canceled after the ready signal");
    // The window tells a cancelled download from a failed one by exactly this text.
    assert_eq!(error, CANCELLED);
    worker.join().unwrap();
    Ok(())
}

#[test]
fn canceling_a_stalled_transfer_returns_at_every_stage() -> Result<()> {
    let (tls, tls_ready) = serve(|_, ready| {
        let _ = ready.send(());
        Ok(())
    })?;
    let (response, response_ready) = serve(|stream, ready| {
        request(stream)?;
        let _ = ready.send(());
        Ok(())
    })?;
    let (body, _body_ready) = serve(|stream, _| {
        request(stream)?;
        stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: keep-alive\r\n\r\npartial",
        )
    })?;
    let (body_ready, body_received) = channel();

    for _ in 0..3 {
        cancel_once(&format!("https://{tls}/stall"), &tls_ready, None)?;
        cancel_once(&format!("http://{response}/stall"), &response_ready, None)?;
        cancel_once(
            &format!("http://{body}/stall"),
            &body_received,
            Some(body_ready.clone()),
        )?;
    }
    Ok(())
}

#[test]
fn a_transfer_delivers_the_head_and_every_byte() -> Result<()> {
    let body: Vec<u8> = (0..300_000u32).map(|n| (n * 31 >> 3) as u8).collect();
    let served = body.clone();
    let (address, _) = serve(move |stream, _| {
        let request = request(stream)?;
        assert!(
            request.starts_with("GET /file?x=1 HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("\r\nRange: bytes=5-\r\n"), "{request}");
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 5-300004/300005\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            served.len()
        )?;
        stream.write_all(&served)
    })?;
    let url = format!("http://{address}/file?x=1");
    let mut sink = Collected::default();
    let headers = [("Range", "bytes=5-")];
    Net::new(true)
        .stream(&url, &headers, &mut sink, &AtomicBool::new(false))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(
        sink.head,
        ResponseHead {
            status: 206,
            content_length: Some(300_000),
            content_range: Some("bytes 5-300004/300005".into()),
        }
    );
    assert_eq!(sink.body, body);
    Ok(())
}

#[test]
fn relative_redirects_are_followed_by_the_validated_winhttp_transport() -> Result<()> {
    let (address, _) = serve(|stream, _| {
        let request = request(stream)?;
        if request.starts_with("GET /start HTTP/1.1\r\n") {
            stream.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: /asset\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
        } else {
            assert!(request.starts_with("GET /asset HTTP/1.1\r\n"), "{request}");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc")
        }
    })?;
    let url = format!("http://{address}/start");
    let mut sink = Collected::default();
    Net::new(true)
        .stream(&url, &[], &mut sink, &AtomicBool::new(false))
        .map_err(anyhow::Error::msg)?;
    assert_eq!(sink.head.status, 200);
    assert_eq!(sink.body, b"abc");
    Ok(())
}

#[test]
fn a_redirect_to_public_plain_http_is_rejected() -> Result<()> {
    let (address, _) = serve(|stream, _| {
        request(stream)?;
        stream.write_all(
            b"HTTP/1.1 302 Found\r\nLocation: http://example.com/blocked\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
    })?;
    let url = format!("http://{address}/start");
    let error = Net::new(true)
        .stream(
            &url,
            &[],
            &mut Collected::default(),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(
        error.contains("Only https:// addresses are used"),
        "{error}"
    );
    Ok(())
}

/// A callback that has handed over the last event is not back in WinHTTP yet. The request
/// that reads the event ends at once, and what the callback still needs stays.
#[test]
fn a_callback_may_return_after_its_request_is_gone() {
    for _ in 0..50 {
        let (events, received) = channel();
        let shared = Shared::new(events, Vec::new());
        let context = shared.context;
        let closing = Closing { shared, received };
        let (published, was_published) = channel();
        let (gone, is_gone) = channel();
        let callback = std::thread::spawn(move || {
            deliver(context, Event::Closed, |events| {
                published.send(()).unwrap();
                is_gone.recv_timeout(Duration::from_secs(5)).unwrap();
                // Its sender still works, only nobody listens.
                assert!(events.send(Event::Sent).is_err());
            });
        });
        was_published.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(closing.finish(Duration::from_secs(5)).is_none());
        assert!(!listeners().contains_key(&context));
        // One that comes later finds nobody.
        // SAFETY: These events have no information to read.
        unsafe { on_status(null_mut(), context, STATUS_SEND_COMPLETE, null_mut(), 0) };
        unsafe { on_status(null_mut(), context, STATUS_HANDLE_CLOSING, null_mut(), 0) };
        gone.send(()).unwrap();
        callback.join().unwrap();
    }
}

/// The last event can be read while a step waits for its own; nothing waits for a second one.
#[test]
fn a_request_whose_last_event_was_read_is_freed() {
    let (events, received) = channel();
    let shared = Shared::new(events, Vec::new());
    let context = shared.context;
    deliver(context, Event::Closed, |_| {});
    assert_eq!(received.recv(), Ok(Event::Closed));
    let started = Instant::now();
    assert!(Closing { shared, received }.finish(Duration::from_secs(30)).is_none());
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_server_that_refuses_says_so_as_it_did_before() -> Result<()> {
    for (status, want) in [
        ("451 Unavailable", " has blocked this address (HTTP 451). Choose another release source in Settings."),
        ("404 Not Found", " has nothing at this address (HTTP 404)."),
        ("416 Range Not Satisfiable", " answered HTTP 416."),
    ] {
        let (address, _) = serve(move |stream, _| {
            request(stream)?;
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        })?;
        let mut sink = Collected::default();
        let error = Net::new(true)
            .stream(&format!("http://{address}/a"), &[], &mut sink, &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(error, format!("{address}{want}"));
        assert_eq!(sink.head, ResponseHead::default(), "nothing is written for it");
    }
    Ok(())
}

/// No answer to WinHTTP, or only one of the PC's proxy: the way of the other systems is tried.
#[test]
fn without_an_answer_the_other_way_is_tried() -> Result<()> {
    for first in ["", "HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"] {
        let mut before = 0;
        let (address, _) = serve(move |stream, _| {
            let request = request(stream)?;
            before += 1;
            if before == 1 {
                stream.write_all(first.as_bytes())?;
                stream.shutdown(std::net::Shutdown::Both)
            } else {
                assert!(request.contains("\r\nRange: bytes=5-\r\n"), "{request}");
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc")
            }
        })?;
        let mut sink = Collected::default();
        Net::new(true)
            .stream(
                &format!("http://{address}/a"),
                &[("Range", "bytes=5-")],
                &mut sink,
                &AtomicBool::new(false),
            )
            .map_err(anyhow::Error::msg)?;
        assert_eq!(sink.body, b"abc", "{first:?}");
    }

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    drop(listener);
    let error = Net::new(true)
        .stream(
            &format!("http://{address}/a"),
            &[],
            &mut Collected::default(),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(error.starts_with(&format!("Could not reach {address}: ")), "{error}");
    Ok(())
}

/// After the first bytes nothing is asked again: the partial file goes on from there.
#[test]
fn a_connection_lost_in_the_middle_says_how_to_go_on() -> Result<()> {
    let (address, _) = serve(|stream, ready| {
        request(stream)?;
        let _ = ready.send(());
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nabc")?;
        stream.shutdown(std::net::Shutdown::Both)
    })?;
    let mut sink = Collected::default();
    let result = Net::new(true).stream(
        &format!("http://{address}/a"),
        &[],
        &mut sink,
        &AtomicBool::new(false),
    );
    assert_eq!(sink.body, b"abc");
    // Some versions of WinHTTP end such an answer without an error; the caller counts the bytes.
    if let Err(error) = result {
        assert!(error.starts_with("The download was interrupted (WinHttp"), "{error}");
        assert!(error.ends_with("Start it again to continue where it stopped."), "{error}");
    }
    Ok(())
}

/// A server that resets the connection as soon as the client has the first `sent` bytes of the
/// `all` it was promised; and a sink that waits there until that is done.
fn reset_after(sent: usize, all: usize) -> Result<(SocketAddr, UntilReset)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let (got, has_got) = channel::<()>();
    let (reset, was_reset) = channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // The last byte of the request is left unread: closed like that, Windows sends a reset.
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {all}\r\nConnection: close\r\n\r\n").unwrap();
        stream.write_all(&vec![7; sent]).unwrap();
        let _ = has_got.recv_timeout(Duration::from_secs(5));
        drop(stream);
        let _ = reset.send(());
    });
    Ok((address, UntilReset { sent, bytes: 0, got, was_reset }))
}

struct UntilReset {
    sent: usize,
    bytes: usize,
    got: Sender<()>,
    was_reset: Receiver<()>,
}

impl ResponseSink for UntilReset {
    fn head(&mut self, _: &ResponseHead) -> Result<(), String> {
        Ok(())
    }

    fn chunk(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.bytes += bytes.len();
        if self.bytes == self.sent {
            self.got.send(()).unwrap();
            self.was_reset.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        Ok(())
    }
}

#[test]
fn a_connection_lost_behind_the_last_byte_is_no_loss() -> Result<()> {
    for _ in 0..20 {
        let (address, mut sink) = reset_after(100_000, 100_000)?;
        let result = Net::new(true).stream(&format!("http://{address}/a"), &[], &mut sink, &AtomicBool::new(false));
        assert_eq!((result, sink.bytes), (Ok(()), 100_000));
    }
    Ok(())
}

#[test]
fn one_lost_before_it_says_how_much_arrived() -> Result<()> {
    for _ in 0..20 {
        let (address, mut sink) = reset_after(99_999, 100_000)?;
        let error = Net::new(true)
            .stream(&format!("http://{address}/a"), &[], &mut sink, &AtomicBool::new(false))
            .unwrap_err();
        assert!(error.starts_with("The download was interrupted (WinHttp"), "{error}");
        assert!(error.contains(" after 99999 of 100000 bytes). Start it again"), "{error}");
    }
    Ok(())
}
