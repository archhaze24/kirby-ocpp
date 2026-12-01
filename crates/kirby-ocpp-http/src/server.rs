//! The connection layer: the accept loop, the per-connection socket wrapper with its stall,
//! deadline and drain rules, and the shutdown.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::Extension;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Sleep;

use tokio_rustls::TlsAcceptor;

use super::limits::{
    DRAIN_BYTES, DRAIN_TIME, HANDSHAKE_TIMEOUT, HEAD_TIMEOUT, Limits, MAX_CONNECTIONS,
    MAX_HANDSHAKES, SHUTDOWN_GRACE, Streaming,
};

/// The rustls server configuration used by an HTTPS listener.
pub type TlsConfig = tokio_rustls::rustls::ServerConfig;

/// A running HTTP control API server.
#[derive(Debug)]
pub struct Server {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Server {
    /// Serves `app` on a bound listener. With TLS, only HTTP/1.1 is advertised.
    /// Other tasks can subscribe to `stop` to shut down alongside the listener.
    pub fn spawn(
        listener: TcpListener,
        app: Router,
        limits: Limits,
        tls: Option<Arc<TlsConfig>>,
        stop: watch::Sender<bool>,
    ) -> Self {
        let tls = tls.map(|config| {
            let mut config = (*config).clone();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            TlsAcceptor::from(Arc::new(config))
        });
        let task = tokio::spawn(serve(listener, app, limits, tls, stop.subscribe()));
        Self { stop, task }
    }

    /// Stops accepting and closes the listener, waits up to three seconds for open requests,
    /// then closes any remaining connections. No connection outlives this call.
    pub async fn finish(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

/// An accepted connection's socket. It gives up when
/// - a write makes no progress for `after` (a client that stopped reading),
/// - the response takes longer than `total` from its first write, unless the handler marked
///   the connection as [`Streaming`],
///
/// and at the end it drains the client's unread request data for a moment (see
/// [`DRAIN_TIME`]) before the socket is closed.
struct StallIo<T> {
    inner: T,
    /// How long a write may make no progress.
    after: Duration,
    /// Armed while a write is pending; cleared by any write progress.
    stall: Option<Pin<Box<Sleep>>>,
    /// How long a response may take to be written.
    total: Duration,
    /// Armed by the first write.
    deadline: Option<Pin<Box<Sleep>>>,
    streaming: Arc<AtomicBool>,
    /// The write side was shut down; the drain is running.
    shut: bool,
    drain: Option<Pin<Box<Sleep>>>,
    drained: usize,
}

impl<T> StallIo<T> {
    fn new(inner: T, limits: Limits, streaming: Arc<AtomicBool>) -> Self {
        Self {
            inner,
            after: limits.write_stall,
            stall: None,
            total: limits.response_deadline,
            deadline: None,
            streaming,
            shut: false,
            drain: None,
            drained: 0,
        }
    }

    /// Applies the stall and deadline rules to the result of a write-side poll.
    fn guard<R>(
        &mut self,
        cx: &mut Context<'_>,
        polled: Poll<io::Result<R>>,
    ) -> Poll<io::Result<R>> {
        if !self.streaming.load(Ordering::Acquire) {
            let total = self.total;
            let deadline = self
                .deadline
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(total)));
            if deadline.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
            }
        }
        match polled {
            Poll::Pending => {
                let sleep = self
                    .stall
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(self.after)));
                if sleep.as_mut().poll(cx).is_ready() {
                    Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
                } else {
                    Poll::Pending
                }
            }
            ready @ Poll::Ready(_) => {
                self.stall = None;
                ready
            }
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for StallIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> AsyncWrite for StallIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.inner).poll_write(cx, buf);
        this.guard(cx, polled)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.inner).poll_flush(cx);
        this.guard(cx, polled)
    }

    /// Shuts the write side down, then reads and discards what the client still sends for up
    /// to [`DRAIN_TIME`] and [`DRAIN_BYTES`] (or until it closes).
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.shut {
            let polled = Pin::new(&mut this.inner).poll_shutdown(cx);
            match this.guard(cx, polled) {
                Poll::Ready(Ok(())) => this.shut = true,
                other => return other,
            }
        }
        let mut scratch = [0_u8; 4096];
        while this.drained < DRAIN_BYTES {
            let mut buf = ReadBuf::new(&mut scratch);
            match Pin::new(&mut this.inner).poll_read(cx, &mut buf) {
                Poll::Ready(Ok(())) if !buf.filled().is_empty() => {
                    this.drained += buf.filled().len();
                }
                Poll::Ready(_) => return Poll::Ready(Ok(())),
                Poll::Pending => break,
            }
        }
        if this.drained >= DRAIN_BYTES {
            return Poll::Ready(Ok(()));
        }
        let drain = this
            .drain
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(DRAIN_TIME)));
        if drain.as_mut().poll(cx).is_ready() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }
}

/// Turns on TCP keepalive (first probe after 30 s idle, then every 10 s, 3 probes) so that a
/// vanished peer (half-open connection) is detected and its slot freed. Best effort.
fn enable_keepalive(stream: &TcpStream) {
    let params = TcpKeepalive::new().with_time(Duration::from_secs(30));
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    let params = params.with_interval(Duration::from_secs(10));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let params = params.with_retries(3);
    let _ = SockRef::from(stream).set_tcp_keepalive(&params);
}

/// Accepts connections until `stopped`, one task each (tracked in a [`JoinSet`]). A connection
/// holds a slot of the cap, gets [`HEAD_TIMEOUT`] from hyper for the request head and carries
/// one request. After the stop signal the listener is dropped at once, open requests get
/// [`SHUTDOWN_GRACE`], then every connection is aborted and awaited: nothing outlives this
/// future.
async fn serve(
    listener: TcpListener,
    app: Router,
    limits: Limits,
    tls: Option<TlsAcceptor>,
    mut stopped: watch::Receiver<bool>,
) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    let handshakes = Arc::new(Semaphore::new(MAX_HANDSHAKES));
    loop {
        tokio::select! {
            () = wait_stopped(&mut stopped) => break,
            Some(_) = connections.join_next() => {}
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    // Out of descriptors or similar: do not spin (but do not miss a stop).
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(50)) => continue,
                        () = wait_stopped(&mut stopped) => break,
                    }
                };
                // Over the cap the socket is dropped (closed) at once.
                let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
                    continue;
                };
                enable_keepalive(&stream);
                let streaming = Arc::new(AtomicBool::new(false));
                let app = app.clone().layer(Extension(Streaming(Arc::clone(&streaming))));
                let mut stop = stopped.clone();
                if let Some(acceptor) = &tls {
                    // Over the handshake cap the socket is dropped (closed) at once.
                    let Ok(handshake) = Arc::clone(&handshakes).try_acquire_owned() else {
                        continue;
                    };
                    let acceptor = acceptor.clone();
                    connections.spawn(async move {
                        let _permit = permit;
                        // A failed, slow or silent handshake just ends the connection: nothing
                        // the peer sent is logged.
                        let accepted =
                            tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream));
                        let stream = tokio::select! {
                            accepted = accepted => match accepted {
                                Ok(Ok(stream)) => stream,
                                _ => return,
                            },
                            () = wait_stopped(&mut stop) => return,
                        };
                        drop(handshake);
                        let io = StallIo::new(stream, limits, streaming);
                        run_connection(io, app, stop).await;
                    });
                } else {
                    connections.spawn(async move {
                        let _permit = permit;
                        let io = StallIo::new(stream, limits, streaming);
                        run_connection(io, app, stop).await;
                    });
                }
            }
        }
    }
    drop(listener);
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    connections.shutdown().await;
}

/// Serves one request on `io` (plain or TLS), then closes; on the stop signal the request in
/// flight is finished first.
async fn run_connection<T>(io: StallIo<T>, app: Router, mut stop: watch::Receiver<bool>)
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = TowerToHyperService::new(app);
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEAD_TIMEOUT)
        .keep_alive(false)
        .serve_connection(TokioIo::new(io), service);
    tokio::pin!(connection);
    tokio::select! {
        _ = connection.as_mut() => {}
        () = wait_stopped(&mut stop) => {
            connection.as_mut().graceful_shutdown();
            let _ = connection.await;
        }
    }
}

/// Resolves when shutdown is signaled or the sender is dropped.
pub async fn wait_stopped(stopped: &mut watch::Receiver<bool>) {
    let _ = stopped.wait_for(|stop| *stop).await;
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// No limit gets in the way.
    const LONG: Limits = Limits {
        write_stall: Duration::from_secs(600),
        response_deadline: Duration::from_secs(600),
        stream_max_age: Duration::from_secs(600),
        ..Limits::DEFAULT
    };

    /// A peer that takes one byte at a time, fast enough never to stall a write, cannot hold
    /// a response longer than the response deadline; a streaming connection is exempt.
    async fn slow_drain(streaming: bool) -> io::Result<()> {
        let (near, mut far) = tokio::io::duplex(1);
        let flag = Arc::new(AtomicBool::new(streaming));
        let mut io = StallIo::new(
            near,
            Limits {
                response_deadline: Duration::from_millis(300),
                ..LONG
            },
            flag,
        );
        let reader = tokio::spawn(async move {
            let mut byte = [0_u8; 1];
            while far.read(&mut byte).await.is_ok_and(|n| n > 0) {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        });
        let result = io.write_all(&[0_u8; 24]).await;
        drop(io);
        reader.await.unwrap();
        result
    }

    #[tokio::test]
    async fn a_response_has_a_total_write_deadline() {
        let error = slow_drain(false).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn a_streaming_connection_has_no_total_write_deadline() {
        slow_drain(true).await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_drains_unread_request_data_but_only_so_much() {
        let (near, mut far) = tokio::io::duplex(8 * 1024);
        let mut io = StallIo::new(near, LONG, Arc::default());
        // A client that keeps sending: the server side must not wait for it to finish.
        let sender = tokio::spawn(async move {
            let chunk = [1_u8; 1024];
            let mut sent = 0;
            while far.write_all(&chunk).await.is_ok() {
                sent += chunk.len();
                if sent > 4 * 1024 * 1024 {
                    break;
                }
            }
            sent
        });
        let started = Instant::now();
        io.shutdown().await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(io.drained >= DRAIN_BYTES, "drained {}", io.drained);
        drop(io);
        assert!(sender.await.unwrap() < 4 * 1024 * 1024);
    }

    #[tokio::test]
    async fn shutdown_returns_at_once_when_the_client_is_done() {
        let (near, far) = tokio::io::duplex(1024);
        drop(far);
        let mut io = StallIo::new(near, LONG, Arc::default());
        let started = Instant::now();
        io.shutdown().await.unwrap();
        assert!(started.elapsed() < DRAIN_TIME);
    }

    #[tokio::test]
    async fn a_write_without_progress_times_out() {
        // The peer end of the pipe is never read: 8 bytes fit, the rest of the write blocks.
        let (near, _far) = tokio::io::duplex(8);
        let mut io = StallIo::new(
            near,
            Limits {
                write_stall: Duration::from_millis(150),
                ..LONG
            },
            Arc::default(),
        );
        let started = Instant::now();
        let error = io.write_all(&[0_u8; 64]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(100));
    }

    #[tokio::test]
    async fn a_slow_but_moving_write_is_left_alone() {
        let (near, mut far) = tokio::io::duplex(8);
        let mut io = StallIo::new(
            near,
            Limits {
                write_stall: Duration::from_secs(1),
                ..LONG
            },
            Arc::default(),
        );
        // Eight gaps of 160 ms: the whole write outlasts the stall limit, while each gap
        // leaves a wide margin for a loaded runner.
        let reader = tokio::spawn(async move {
            let mut got = 0;
            let mut chunk = [0_u8; 8];
            while got < 64 {
                tokio::time::sleep(Duration::from_millis(160)).await;
                got += far.read(&mut chunk).await.unwrap();
            }
        });
        io.write_all(&[0_u8; 64]).await.unwrap();
        reader.await.unwrap();
    }
}
