use std::{future::Future, net::SocketAddr, pin::Pin, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use hyper::{
    Method, Request, Response, StatusCode,
    header::{self, HeaderMap, HeaderValue},
    http::uri::Authority,
    server::conn::http2,
    service::service_fn,
    upgrade,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use subtle::ConstantTimeEq;
use tokio::{io, sync::mpsc, task::JoinSet};

use crate::{BoxStream, PADDING, TunnelStream, connect_authority, padding};

type Connect = dyn Fn(ConnectRequest) -> Pin<Box<dyn Future<Output = Result<BoxStream, ConnectError>> + Send>>
    + Send
    + Sync;
type Relay = Pin<Box<dyn Future<Output = std::io::Result<()>> + Send>>;

/// A user's HTTP Basic credentials.
#[derive(Clone)]
pub struct Credentials {
    username: String,
    password: String,
}

impl Credentials {
    /// Constructs credentials with a username that HTTP Basic can represent.
    pub fn new(username: String, password: String) -> std::io::Result<Self> {
        if username.is_empty() || username.contains(':') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid HTTP Basic username",
            ));
        }
        Ok(Self { username, password })
    }

    pub(crate) fn authorization(&self) -> String {
        format!(
            "Basic {}",
            STANDARD.encode(format!("{}:{}", self.username, self.password))
        )
    }
}

/// One authenticated tunnel request, including its network peer.
pub struct ConnectRequest {
    /// Target authority, including a port.
    pub target: Authority,
    /// Authenticated username.
    pub user: String,
    /// The proxy connection's remote address.
    pub peer: SocketAddr,
}

/// Failure to route an authenticated request.
pub enum ConnectError {
    /// Routing policy rejected the destination.
    Rejected,
    /// The connection could not be established.
    Dial(std::io::Error),
}

/// An authenticated NaiveProxy inbound with a caller-supplied CONNECT handler.
#[derive(Clone)]
pub struct Server {
    users: Arc<[Credentials]>,
    connect: Arc<Connect>,
}

impl Server {
    /// Creates a server that routes CONNECT through the supplied closure.
    pub fn new<F>(
        users: Vec<Credentials>,
        connect: impl Fn(ConnectRequest) -> F + Send + Sync + 'static,
    ) -> std::io::Result<Self>
    where
        F: Future<Output = Result<BoxStream, ConnectError>> + Send + 'static,
    {
        if users.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "NaiveProxy requires at least one user",
            ));
        }
        Ok(Self {
            users: users.into(),
            connect: Arc::new(move |request| Box::pin(connect(request))),
        })
    }

    pub(super) async fn prepare<B>(
        &self,
        request: &Request<B>,
        peer: SocketAddr,
    ) -> (Response<()>, Option<BoxStream>, bool) {
        match self.open(request, peer).await {
            Ok(upstream) => {
                let padded = request
                    .headers()
                    .get(&PADDING)
                    .is_some_and(|value| !value.is_empty());
                let mut reply = response(StatusCode::OK);
                if padded {
                    let value =
                        HeaderValue::from_str(&padding::header(30, 62)).expect("ASCII padding");
                    reply.headers_mut().insert(PADDING, value);
                }
                (reply, Some(upstream), padded)
            }
            Err(status) => {
                let mut reply = response(status);
                if status == StatusCode::PROXY_AUTHENTICATION_REQUIRED {
                    reply.headers_mut().insert(
                        header::PROXY_AUTHENTICATE,
                        HeaderValue::from_static("Basic realm=\"naiveproxy\""),
                    );
                }
                (reply, None, false)
            }
        }
    }

    async fn open<B>(
        &self,
        request: &Request<B>,
        peer: SocketAddr,
    ) -> Result<BoxStream, StatusCode> {
        if request.method() != Method::CONNECT {
            return Err(StatusCode::BAD_REQUEST);
        }
        let target = connect_authority(request.uri()).ok_or(StatusCode::BAD_REQUEST)?;
        let user = self
            .authenticate(request.headers())
            .ok_or(StatusCode::PROXY_AUTHENTICATION_REQUIRED)?;
        match (self.connect)(ConnectRequest { target, user, peer }).await {
            Ok(upstream) => Ok(upstream),
            Err(ConnectError::Rejected) => Err(StatusCode::FORBIDDEN),
            Err(ConnectError::Dial(error)) if error.kind() == std::io::ErrorKind::TimedOut => {
                Err(StatusCode::GATEWAY_TIMEOUT)
            }
            Err(ConnectError::Dial(_)) => Err(StatusCode::BAD_GATEWAY),
        }
    }

    fn authenticate(&self, headers: &HeaderMap) -> Option<String> {
        let value = headers.get(header::PROXY_AUTHORIZATION)?.to_str().ok()?;
        let (scheme, token) = value.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("basic") {
            return None;
        }
        let decoded = STANDARD.decode(token.trim()).ok()?;
        let (user, password) = decoded.split_at(decoded.iter().position(|byte| *byte == b':')?);
        self.users.iter().find_map(|credentials| {
            let user_matches = user.ct_eq(credentials.username.as_bytes());
            let password_matches = password[1..].ct_eq(credentials.password.as_bytes());
            bool::from(user_matches & password_matches).then(|| credentials.username.clone())
        })
    }

    /// Serves a stream that has already negotiated HTTP/2 over TLS.
    pub async fn serve_h2(
        &self,
        stream: impl TunnelStream,
        peer: SocketAddr,
    ) -> std::io::Result<()> {
        let server = self.clone();
        let (send, mut recv) = mpsc::channel::<Relay>(128);
        let service = service_fn(move |mut request| {
            let send = send.clone();
            let server = server.clone();
            async move {
                let (mut reply, upstream, padded) = server.prepare(&request, peer).await;
                if let Some(upstream) = upstream {
                    let upgraded = upgrade::on(&mut request);
                    let job = Box::pin(async move {
                        let stream = TokioIo::new(upgraded.await.map_err(std::io::Error::other)?);
                        relay(stream, upstream, padded).await
                    });
                    if send.try_send(job).is_err() {
                        reply = response(StatusCode::SERVICE_UNAVAILABLE);
                    }
                }
                Ok::<_, std::convert::Infallible>(
                    reply.map(|()| http_body_util::Empty::<Bytes>::new()),
                )
            }
        });
        let mut connection = std::pin::pin!(
            http2::Builder::new(TokioExecutor::new())
                .max_concurrent_streams(128)
                .serve_connection(TokioIo::new(stream), service)
        );
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                result = &mut connection => return result.map_err(std::io::Error::other),
                Some(relay) = recv.recv() => { tasks.spawn(relay); }
                Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                    if let Err(error) = result.map_err(std::io::Error::other).flatten() {
                        tracing::debug!(%error, "Naive HTTP/2 relay ended");
                    }
                }
            }
        }
    }
}

pub(super) async fn relay(
    stream: impl TunnelStream,
    mut upstream: BoxStream,
    padded: bool,
) -> std::io::Result<()> {
    io::copy_bidirectional(&mut padding::Padded::new(stream, padded), &mut upstream).await?;
    Ok(())
}

fn response(status: StatusCode) -> Response<()> {
    let mut response = Response::new(());
    *response.status_mut() = status;
    response
}
