use std::{future::Future, io, net::SocketAddr, sync::Arc, time::Duration};

use bytes::{Buf, Bytes};
use quinn::{Endpoint, TokioRuntime, crypto::rustls::QuicServerConfig};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::JoinSet,
};

use crate::{Server, server::relay};

/// A bound NaiveProxy HTTP/3 listener.
pub struct QuicServer {
    endpoint: Endpoint,
    server: Server,
    handshake_timeout: Duration,
}

impl QuicServer {
    /// Wraps a bound UDP socket in a QUIC endpoint using HTTP/3 ALPN.
    ///
    /// Supply the certificate and key through `tls` and call on a Tokio
    /// runtime. This constructor selects `h3` as the endpoint's ALPN.
    pub fn new(
        socket: std::net::UdpSocket,
        mut tls: rustls::ServerConfig,
        server: Server,
        handshake_timeout: Duration,
    ) -> io::Result<Self> {
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let crypto = QuicServerConfig::try_from(tls).map_err(io::Error::other)?;
        let config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        socket.set_nonblocking(true)?;
        let endpoint = Endpoint::new(
            Default::default(),
            Some(config),
            socket,
            Arc::new(TokioRuntime),
        )?;
        Ok(Self {
            endpoint,
            server,
            handshake_timeout,
        })
    }

    /// Serves CONNECT until the shutdown future resolves.
    ///
    /// Shutdown closes the endpoint, stops outstanding connection tasks, and
    /// waits for the endpoint to become idle.
    pub async fn serve(self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                () = &mut shutdown => break,
                Some(result) = connections.join_next(), if !connections.is_empty() => {
                    if let Err(error) = result.map_err(io::Error::other).flatten() {
                        tracing::debug!(%error, "Naive HTTP/3 connection ended");
                    }
                }
                incoming = self.endpoint.accept() => {
                    let Some(incoming) = incoming else { break };
                    let server = self.server.clone();
                    connections.spawn(async move {
                        let peer = incoming.remote_address();
                        let connection = tokio::time::timeout(self.handshake_timeout, incoming)
                            .await?.map_err(io::Error::other)?;
                        serve_connection(connection, peer, server).await
                    });
                }
            }
        }
        self.endpoint.close(0u32.into(), b"");
        connections.shutdown().await;
        self.endpoint.wait_idle().await;
    }
}

async fn serve_connection(
    connection: quinn::Connection,
    peer: SocketAddr,
    server: Server,
) -> io::Result<()> {
    let mut h3 = h3::server::Connection::new(h3_quinn::Connection::new(connection))
        .await
        .map_err(io::Error::other)?;
    let mut requests = JoinSet::new();
    loop {
        tokio::select! {
            next = h3.accept() => {
                let Some(request) = next.map_err(io::Error::other)? else { return Ok(()) };
                let server = server.clone();
                requests.spawn(async move {
                    let (request, stream) = request.resolve_request().await.map_err(io::Error::other)?;
                    serve_request(request, stream, peer, server).await
                });
            }
            Some(result) = requests.join_next(), if !requests.is_empty() => {
                if let Err(error) = result.map_err(io::Error::other).flatten() {
                    tracing::debug!(%error, "Naive HTTP/3 request ended");
                }
            }
        }
    }
}

async fn serve_request(
    request: hyper::Request<()>,
    mut stream: h3::server::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>,
    peer: SocketAddr,
    server: Server,
) -> io::Result<()> {
    let (reply, upstream, padded) = server.prepare(&request, peer).await;
    stream
        .send_response(reply)
        .await
        .map_err(io::Error::other)?;
    let Some(upstream) = upstream else {
        return stream.finish().await.map_err(io::Error::other);
    };
    let (client, carrier) = tokio::io::duplex(32 * 1024);
    let (mut read, mut write) = tokio::io::split(carrier);
    let (mut send, mut receive) = stream.split();
    let read_from_h3 = async {
        while let Some(mut chunk) = receive.recv_data().await.map_err(io::Error::other)? {
            while chunk.has_remaining() {
                let data = chunk.chunk();
                write.write_all(data).await?;
                let count = data.len();
                chunk.advance(count);
            }
        }
        write.shutdown().await
    };
    let write_to_h3 = async {
        let mut buffer = [0; 16 * 1024];
        loop {
            let count = read.read(&mut buffer).await?;
            if count == 0 {
                return send.finish().await.map_err(io::Error::other);
            }
            send.send_data(Bytes::copy_from_slice(&buffer[..count]))
                .await
                .map_err(io::Error::other)?;
        }
    };
    tokio::try_join!(read_from_h3, write_to_h3, relay(client, upstream, padded))?;
    Ok(())
}
