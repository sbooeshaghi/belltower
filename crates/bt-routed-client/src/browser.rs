use crate::{
    peer::{destination, pinned_certificate},
    socket::Socket,
};
use bytes::Bytes;
use cookie_store::CookieStore;
use futures_util::future::{self, AbortHandle, Abortable, Either};
use gloo_timers::{callback::Timeout, future::TimeoutFuture};
use http::{Method, Request, Response, header};
use http_body_util::{BodyExt, Full};
use hyper::{
    body::{Body, Incoming},
    client::conn::http1,
};
use hyper_util::rt::TokioIo;
use js_sys::Uint8Array;
use rustls::{
    ClientConfig, RootCertStore,
    crypto::ring,
    pki_types::{CertificateDer, ServerName},
};
use std::{
    cell::{Cell, RefCell},
    fmt::Display,
    rc::Rc,
    sync::Arc,
};
use tokio::sync::watch;
use tokio_rustls::TlsConnector;
use url::Url;
use wasm_bindgen::{closure::Closure, prelude::*};
use wasm_bindgen_futures::spawn_local;
use web_sys::{AbortSignal, Headers};

const TIMEOUT_MS: u32 = 120_000;
const HOST: &str = "workspace.invalid";
const REQUEST_HEADERS: &[&str] = &[
    "content-type",
    "x-belltower-workspace",
    "x-belltower-participant",
    "if-none-match",
    "last-event-id",
];
const RESPONSE_HEADERS: &[&str] = &[
    "content-type",
    "etag",
    "x-workspace-file-size",
    "location",
    "content-disposition",
];

fn error(message: impl Display) -> JsValue {
    js_sys::Error::new(&message.to_string()).into()
}

struct Listener {
    signal: AbortSignal,
    callback: Closure<dyn FnMut()>,
}
impl Listener {
    fn new(signal: &AbortSignal, mut action: impl FnMut() + 'static) -> Result<Self, JsValue> {
        if signal.aborted() {
            action();
        }
        let callback = Closure::wrap(Box::new(action) as Box<dyn FnMut()>);
        signal.add_event_listener_with_callback("abort", callback.as_ref().unchecked_ref())?;
        Ok(Self {
            signal: signal.clone(),
            callback,
        })
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self
            .signal
            .remove_event_listener_with_callback("abort", self.callback.as_ref().unchecked_ref());
    }
}

struct Channel {
    sender: http1::SendRequest<Full<Bytes>>,
    driver: AbortHandle,
    writes: watch::Receiver<()>,
}

impl Channel {
    async fn send(
        &mut self,
        request: Request<Full<Bytes>>,
    ) -> Result<hyper::Result<Response<Incoming>>, JsValue> {
        self.writes.borrow_and_update();
        // Bound a stalled upload and the subsequent wait for headers. A busy
        // browser WebSocket can keep draining a large upload past two minutes.
        let stalled = async {
            loop {
                match future::select(
                    Box::pin(self.writes.changed()),
                    TimeoutFuture::new(TIMEOUT_MS),
                )
                .await
                {
                    Either::Left((Ok(()), _)) => continue,
                    // Driver shutdown delivers the HTTP error through send_request.
                    Either::Left((Err(_), _)) => return future::pending().await,
                    Either::Right(_) => return,
                }
            }
        };
        match future::select(
            Box::pin(self.sender.send_request(request)),
            Box::pin(stalled),
        )
        .await
        {
            Either::Left((response, _)) => Ok(response),
            Either::Right(_) => Err(error("Timed out waiting for the workspace.")),
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.driver.abort();
    }
}
struct Idle {
    id: u64,
    channel: Channel,
    _expiry: Timeout,
}
struct Client {
    tls: TlsConnector,
    certificate: CertificateDer<'static>,
    wire: Url,
    origin: String,
    cookies: RefCell<CookieStore>,
    idle: RefCell<Vec<Idle>>,
    next_id: Cell<u64>,
}
impl Client {
    async fn channel(&self, reuse: bool) -> Result<(Channel, bool), JsValue> {
        let acquire = async {
            if reuse {
                loop {
                    let next = self.idle.borrow_mut().pop();
                    let Some(mut idle) = next else { break };
                    if idle.channel.sender.ready().await.is_ok() {
                        return Ok((idle.channel, true));
                    }
                }
            }
            Ok((self.connect().await?, false))
        };
        match future::select(Box::pin(acquire), TimeoutFuture::new(TIMEOUT_MS)).await {
            Either::Left((channel, _)) => channel,
            Either::Right(_) => Err(error("Timed out connecting to the workspace.")),
        }
    }

    async fn connect(&self) -> Result<Channel, JsValue> {
        let (write_progress, writes) = watch::channel(());
        let socket = Socket::connect(self.wire.as_str(), write_progress)
            .await
            .map_err(error)?;
        let name = ServerName::try_from(HOST).map_err(error)?;
        let tls = self.tls.connect(name, socket).await.map_err(error)?;
        if tls
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|certs| certs.first())
            != Some(&self.certificate)
        {
            return Err(error(
                "The connected workspace certificate does not match the invitation.",
            ));
        }
        let (sender, connection) = http1::handshake(TokioIo::new(tls)).await.map_err(error)?;
        let (driver, registration) = AbortHandle::new_pair();
        spawn_local(async move {
            let _ = Abortable::new(connection, registration).await;
        });
        Ok(Channel {
            sender,
            driver,
            writes,
        })
    }

    fn recycle(self: &Rc<Self>, channel: Channel) {
        if channel.sender.is_closed() || self.idle.borrow().len() >= 8 {
            return;
        }
        let owner = Rc::downgrade(self);
        let id = self.next_id.get();
        self.next_id.set(id.wrapping_add(1));
        let expiry = Timeout::new(30_000, move || {
            if let Some(client) = owner.upgrade() {
                client.idle.borrow_mut().retain(|idle| idle.id != id);
            }
        });
        self.idle.borrow_mut().push(Idle {
            id,
            channel,
            _expiry: expiry,
        });
    }
}

#[wasm_bindgen]
pub struct WorkspaceTransport {
    client: Rc<Client>,
}

#[wasm_bindgen]
impl WorkspaceTransport {
    #[wasm_bindgen(constructor)]
    pub fn new(
        pin: &str,
        certificate: &str,
        connection: &str,
    ) -> Result<WorkspaceTransport, JsValue> {
        let certificate = pinned_certificate(pin, certificate).map_err(error)?;
        let mut roots = RootCertStore::empty();
        roots.add(certificate.clone()).map_err(error)?;
        let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(error)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let origin = web_sys::window()
            .ok_or_else(|| error("A browser window is required."))?
            .location()
            .origin()?;
        let mut wire = Url::parse(&origin).map_err(error)?;
        if wire.scheme() != "https" {
            return Err(error("Open the workspace over HTTPS."));
        }
        wire.set_scheme("wss")
            .map_err(|_| error("Invalid workspace origin."))?;
        wire.set_path(&format!("/connect/wire/{pin}"));
        wire.query_pairs_mut().append_pair("connection", connection);
        Ok(Self {
            client: Rc::new(Client {
                tls: TlsConnector::from(Arc::new(config)),
                certificate,
                wire,
                origin,
                cookies: Default::default(),
                idle: Default::default(),
                next_id: Cell::new(0),
            }),
        })
    }

    /// Start the pinned channel while the router issues a one-time grant.
    /// No HTTP request or session credential travels on this connection yet.
    pub async fn preconnect(&self) -> Result<(), JsValue> {
        let (channel, _) = self.client.channel(true).await?;
        self.client.recycle(channel);
        Ok(())
    }

    pub async fn request(
        &self,
        method: &str,
        path: &str,
        headers: Headers,
        body: Uint8Array,
        signal: AbortSignal,
    ) -> Result<WorkspaceResponse, JsValue> {
        let path = destination(method, path, body.length() as usize).map_err(error)?;
        let url = Url::parse(&format!("https://{HOST}{path}")).map_err(error)?;
        let mut request = Request::builder()
            .method(method)
            .uri(path.as_str())
            .header(header::HOST, HOST);
        for &name in REQUEST_HEADERS {
            if let Some(value) = headers.get(name)? {
                request = request.header(name, value);
            }
        }
        if method == "POST" {
            request = request.header(header::ORIGIN, &self.client.origin);
        }
        let cookies = self
            .client
            .cookies
            .borrow()
            .get_request_values(&url)
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        if !cookies.is_empty() {
            request = request.header(header::COOKIE, cookies);
        }
        let request = request
            .body(Full::new(Bytes::from(body.to_vec())))
            .map_err(error)?;
        let (cancel, registration) = AbortHandle::new_pair();
        let listener = Listener::new(&signal, move || cancel.abort())?;
        let exchange = async {
            let (mut channel, reused) = self.client.channel(true).await?;
            // A peer can close an idle connection after Hyper reports it ready.
            // A POST could already have reached the workspace when its reply is lost.
            let retry = (reused && request.method() == Method::GET).then(|| request.clone());
            let response = match channel.send(request).await? {
                Ok(response) => response,
                Err(e) => {
                    let request = retry.ok_or_else(|| error(e))?;
                    drop(channel);
                    channel = self.client.channel(false).await?.0;
                    channel.send(request).await?.map_err(error)?
                }
            };
            Ok::<_, JsValue>((channel, response))
        };
        let (channel, response) = Abortable::new(exchange, registration)
            .await
            .map_err(|_| error("Workspace request cancelled."))??;
        drop(listener);
        for value in response.headers().get_all(header::SET_COOKIE) {
            if let Ok(value) = value.to_str() {
                let _ = self.client.cookies.borrow_mut().parse(value, &url);
            }
        }
        let headers = Headers::new()?;
        for &name in RESPONSE_HEADERS {
            if let Some(value) = response.headers().get(name).and_then(|h| h.to_str().ok()) {
                headers.set(name, value)?;
            }
        }
        let status = response.status().as_u16();
        let transfer = Rc::new(RefCell::new(Some(Transfer {
            channel,
            body: Some(response.into_body()),
        })));
        let active = Rc::downgrade(&transfer);
        let abort = Listener::new(&signal, move || {
            if let Some(transfer) = active.upgrade() {
                transfer.borrow_mut().take();
            }
        })?;
        Ok(WorkspaceResponse {
            status,
            headers,
            transfer,
            abort: RefCell::new(Some(abort)),
            client: self.client.clone(),
        })
    }
}

struct Transfer {
    channel: Channel,
    body: Option<Incoming>,
}

#[wasm_bindgen]
pub struct WorkspaceResponse {
    status: u16,
    headers: Headers,
    transfer: Rc<RefCell<Option<Transfer>>>,
    abort: RefCell<Option<Listener>>,
    client: Rc<Client>,
}
#[wasm_bindgen]
impl WorkspaceResponse {
    #[wasm_bindgen(getter)]
    pub fn status(&self) -> u16 {
        self.status
    }
    #[wasm_bindgen(getter)]
    pub fn headers(&self) -> Headers {
        self.headers.clone()
    }

    pub async fn read(&self) -> Result<JsValue, JsValue> {
        let mut body = self
            .transfer
            .borrow_mut()
            .as_mut()
            .and_then(|t| t.body.take())
            .ok_or_else(|| error("Workspace response is closed or already being read."))?;
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|e| {
                self.close();
                error(e)
            })?;
            if let Ok(data) = frame.into_data()
                && !data.is_empty()
            {
                let mut transfer = self.transfer.borrow_mut();
                let transfer = transfer
                    .as_mut()
                    .ok_or_else(|| error("Workspace request cancelled."))?;
                transfer.body = Some(body);
                return Ok(Uint8Array::from(data.as_ref()).into());
            }
        }
        self.abort.borrow_mut().take();
        let finished = self
            .transfer
            .borrow_mut()
            .take()
            .ok_or_else(|| error("Workspace request cancelled."))?;
        self.client.recycle(finished.channel);
        Ok(JsValue::NULL)
    }

    pub fn close(&self) {
        self.abort.borrow_mut().take();
        if let Some(transfer) = self.transfer.borrow_mut().take()
            && transfer.body.as_ref().is_some_and(Body::is_end_stream)
        {
            self.client.recycle(transfer.channel);
        }
    }
}
