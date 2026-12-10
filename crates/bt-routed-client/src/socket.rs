//! A bounded byte stream over the browser's binary WebSocket.
use bytes::{Buf, Bytes};
use futures_util::future::poll_fn;
use gloo_timers::future::TimeoutFuture;
use js_sys::{ArrayBuffer, Uint8Array};
use std::{
    cell::RefCell,
    collections::VecDeque,
    future::Future,
    io,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker, ready},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::watch,
};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{BinaryType, MessageEvent, WebSocket};

const MAX_FRAME: usize = 128 * 1024;
const MAX_QUEUED: usize = 32 << 20;

#[derive(Default)]
struct Inbox {
    frames: VecDeque<Bytes>,
    queued: usize,
    ended: bool,
    error: Option<&'static str>,
    waiter: Option<Waker>,
}

impl Inbox {
    fn wake(&mut self) {
        if let Some(waker) = self.waiter.take() {
            waker.wake();
        }
    }
}

pub struct Socket {
    ws: WebSocket,
    inbox: Rc<RefCell<Inbox>>,
    drain: Option<TimeoutFuture>,
    buffered: u32,
    write_progress: watch::Sender<()>,
    _opened: Closure<dyn FnMut()>,
    _ended: Closure<dyn FnMut()>,
    _failed: Closure<dyn FnMut()>,
    _received: Closure<dyn FnMut(MessageEvent)>,
}

impl Socket {
    pub async fn connect(url: &str, write_progress: watch::Sender<()>) -> io::Result<Self> {
        let ws = WebSocket::new(url)
            .map_err(|_| io::Error::other("Cannot open the workspace relay."))?;
        ws.set_binary_type(BinaryType::Arraybuffer);
        let inbox = Rc::new(RefCell::new(Inbox::default()));
        let state = inbox.clone();
        let opened = Closure::wrap(Box::new(move || state.borrow_mut().wake()) as Box<dyn FnMut()>);
        let state = inbox.clone();
        let ended = Closure::wrap(Box::new(move || {
            let mut input = state.borrow_mut();
            input.ended = true;
            input.wake();
        }) as Box<dyn FnMut()>);
        let state = inbox.clone();
        let failed = Closure::wrap(Box::new(move || {
            let mut input = state.borrow_mut();
            input
                .error
                .get_or_insert("The workspace relay disconnected.");
            input.wake();
        }) as Box<dyn FnMut()>);
        let state = inbox.clone();
        let wire = ws.clone();
        let received = Closure::wrap(Box::new(move |event: MessageEvent| {
            let mut input = state.borrow_mut();
            if input.error.is_some() {
                return;
            }
            let frame = event.data().dyn_into::<ArrayBuffer>().ok();
            match frame {
                Some(frame)
                    if frame.byte_length() > 0 && frame.byte_length() as usize <= MAX_FRAME =>
                {
                    if input.queued + frame.byte_length() as usize > MAX_QUEUED {
                        input.error = Some(
                            "The workspace stream filled its 32 MiB receive buffer. Reopen the stream to continue.",
                        );
                        let _ = wire.close();
                    } else {
                        let bytes = Bytes::from(Uint8Array::new(&frame).to_vec());
                        input.queued += bytes.len();
                        input.frames.push_back(bytes);
                    }
                }
                Some(frame) if frame.byte_length() == 0 => {}
                _ => {
                    input.error = Some("Invalid or oversized workspace relay frame.");
                    let _ = wire.close();
                }
            }
            input.wake();
        }) as Box<dyn FnMut(MessageEvent)>);
        ws.set_onopen(Some(opened.as_ref().unchecked_ref()));
        ws.set_onclose(Some(ended.as_ref().unchecked_ref()));
        ws.set_onerror(Some(failed.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(received.as_ref().unchecked_ref()));
        let socket = Self {
            ws,
            inbox,
            drain: None,
            buffered: 0,
            write_progress,
            _opened: opened,
            _ended: ended,
            _failed: failed,
            _received: received,
        };
        poll_fn(|cx| {
            let mut input = socket.inbox.borrow_mut();
            match socket.ws.ready_state() {
                WebSocket::OPEN if input.error.is_none() => Poll::Ready(Ok(())),
                WebSocket::CONNECTING if input.error.is_none() => {
                    input.waiter = Some(cx.waker().clone());
                    Poll::Pending
                }
                _ => Poll::Ready(Err(io::Error::other("The workspace relay is unavailable."))),
            }
        })
        .await?;
        Ok(socket)
    }

    fn capacity(&mut self, cx: &mut Context<'_>, limit: u32) -> Poll<io::Result<()>> {
        if self.ws.ready_state() != WebSocket::OPEN {
            return Poll::Ready(Err(io::Error::other("The workspace relay closed.")));
        }
        loop {
            let buffered = self.ws.buffered_amount();
            if buffered < self.buffered {
                self.write_progress.send_replace(());
            }
            self.buffered = buffered;
            if buffered <= limit {
                break;
            }
            let timer = self.drain.get_or_insert_with(|| TimeoutFuture::new(8));
            ready!(Pin::new(timer).poll(cx));
            self.drain = None;
        }
        self.drain = None;
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut input = self.inbox.borrow_mut();
        if let Some(message) = input.error {
            return Poll::Ready(Err(io::Error::other(message)));
        }
        if let Some(frame) = input.frames.front_mut() {
            let n = buf.remaining().min(frame.len());
            buf.put_slice(&frame[..n]);
            frame.advance(n);
            if frame.is_empty() {
                input.frames.pop_front();
            }
            input.queued -= n;
        } else if !input.ended && buf.remaining() > 0 {
            input.waiter = Some(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.capacity(cx, 256 * 1024))?;
        let n = buf.len().min(MAX_FRAME);
        self.ws
            .send_with_u8_array(&buf[..n])
            .map_err(|_| io::Error::other("Sending to the workspace relay failed."))?;
        self.buffered = self.ws.buffered_amount();
        if n > 0 {
            self.write_progress.send_replace(());
        }
        Poll::Ready(Ok(n))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.capacity(cx, 0)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.capacity(cx, 0))?;
        let _ = self.ws.close();
        Poll::Ready(Ok(()))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.ws.set_onopen(None);
        self.ws.set_onclose(None);
        self.ws.set_onerror(None);
        self.ws.set_onmessage(None);
        let _ = self.ws.close();
    }
}
