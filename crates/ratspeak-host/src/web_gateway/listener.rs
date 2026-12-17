//! Bounded TCP/TLS acceptance. Slow handshakes do not serialize other visitors.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::ConnectInfo;
use axum::serve::Listener;
use axum::{Extension, Router};
use futures_util::stream::{FuturesUnordered, StreamExt};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

#[derive(Clone, Copy)]
pub(super) struct Peer(pub SocketAddr);

enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

pub(super) struct ClientIo {
    inner: Stream,
    _connection: OwnedSemaphorePermit,
}

impl AsyncRead for ClientIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            Stream::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Stream::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ClientIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut self.get_mut().inner {
            Stream::Plain(stream) => Pin::new(stream).poll_write(cx, bytes),
            Stream::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, bytes),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            Stream::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Stream::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().inner {
            Stream::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Stream::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

type Handshake = Pin<Box<dyn Future<Output = Option<(ClientIo, SocketAddr)>> + Send>>;

pub(super) struct GatewayListener {
    tcp: TcpListener,
    tls: Option<TlsAcceptor>,
    connections: Arc<Semaphore>,
    pending: FuturesUnordered<Handshake>,
}

impl GatewayListener {
    pub(super) fn new(tcp: TcpListener, tls: Option<Arc<rustls::ServerConfig>>) -> Self {
        Self {
            tcp,
            tls: tls.map(TlsAcceptor::from),
            connections: Arc::new(Semaphore::new(64)),
            pending: FuturesUnordered::new(),
        }
    }

    /// Axum routes over Hyper HTTP/1, with a deadline for every request header.
    /// The acceptance permit also bounds connections that upgrade to WebSocket.
    pub(super) async fn serve(mut self, router: Router, mut stopped: watch::Receiver<bool>) {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = stopped.changed() => break,
                Some(_) = connections.join_next(), if !connections.is_empty() => {},
                (io, peer) = self.accept() => {
                    let router = router.clone().layer(Extension(ConnectInfo(Peer(peer))));
                    let mut stopped = stopped.clone();
                    connections.spawn(async move {
                        let mut builder = hyper::server::conn::http1::Builder::new();
                        builder.timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(10))
                            .max_headers(64)
                            .max_buf_size(32 * 1024);
                        let connection = builder.serve_connection(TokioIo::new(io), TowerToHyperService::new(router)).with_upgrades();
                        tokio::pin!(connection);
                        tokio::select! {
                            _ = &mut connection => {},
                            _ = stopped.changed() => {
                                connection.as_mut().graceful_shutdown();
                                let _ = tokio::time::timeout(Duration::from_secs(1), connection).await;
                            }
                        }
                    });
                }
            }
        }
        // All children see the same stop signal. Dropping JoinSet aborts any
        // connection that still has not exited after the grace period.
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while connections.join_next().await.is_some() {}
        })
        .await;
    }
}

impl Listener for GatewayListener {
    type Io = ClientIo;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (ClientIo, SocketAddr) {
        loop {
            tokio::select! {
                Some(result) = self.pending.next(), if !self.pending.is_empty() => {
                    if let Some(client) = result { return client; }
                }
                accepted = self.tcp.accept(), if self.pending.len() < 16 => {
                    let Ok((stream, peer)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let Ok(connection) = self.connections.clone().try_acquire_owned() else { continue; };
                    let tls = self.tls.clone();
                    self.pending.push(Box::pin(async move {
                        let _ = stream.set_nodelay(true);
                        let inner = match tls {
                            None => Stream::Plain(stream),
                            Some(tls) => {
                                let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_secs(8), tls.accept(stream)).await else { return None; };
                                Stream::Tls(Box::new(stream))
                            }
                        };
                        Some((ClientIo { inner, _connection: connection }, peer))
                    }));
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }
}
