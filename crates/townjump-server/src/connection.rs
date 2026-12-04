// JS: holesail-server/index.js:HolesailServer.onConnection/handleTCP/handleUDP; splicing is townjump-pipe. Related: start.rs.
// Accounting of `activeConnections` (for logs only) and one task per incoming connection. `Transport::Both` (townjump
// only) reads the stream tag first and then runs the TCP or UDP branch (townjump-pipe/src/mux.rs).
use crate::watched::Watched;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use townjump_dht::{DhtConnection, Duplex, Incoming};
use townjump_jsval::{JsValue, Transport, to_port};
use townjump_keys::z32;
use townjump_logger::Logger;
use townjump_pipe::{
    PipeStats, PiperOpts, StreamKind, TAG_TIMEOUT, pipe_tcp_server, pipe_udp_framed_server,
    recv_kind,
};

/// Incoming stream that reports its closing to the connection accounting.
type Remote = Watched<Box<dyn Duplex>>;

/// Everything connection acceptance needs; cloned into tasks.
#[derive(Clone)]
pub(crate) struct Acceptor {
    pub logger: Logger,
    pub host: JsValue,
    pub port: JsValue,
    pub transport: Transport,
    active: Arc<Mutex<HashMap<String, usize>>>,
    stats: Arc<PipeStats>,
}

impl Acceptor {
    pub(crate) fn new(logger: Logger, host: JsValue, port: JsValue, transport: Transport) -> Self {
        Acceptor {
            logger,
            host,
            port,
            transport,
            active: Arc::default(),
            stats: Arc::default(),
        }
    }

    /// Accepts connections while the server is open.
    pub(crate) async fn run(self, mut incoming: Incoming) {
        while let Some(connection) = incoming.accept().await {
            self.on_connection(connection);
        }
    }

    fn on_connection(&self, connection: DhtConnection) {
        let key = z32::encode(&connection.remote_public_key);
        self.logger
            .debug(&format!("Incoming connection received from {key}"));
        *self.active.lock().unwrap().entry(key.clone()).or_insert(0) += 1;
        let remote = self.watch(connection, key);
        match self.transport {
            Transport::Tcp => self.handle_tcp(remote),
            Transport::Udp => self.handle_udp(remote),
            Transport::Both => self.handle_tagged(remote),
        }
    }

    fn handle_tcp(&self, remote: Remote) {
        self.logger.debug("Handling TCP connection");
        tokio::spawn(self.clone().pipe_tcp(remote));
        self.logger.debug("TCP connection piped");
    }

    fn handle_udp(&self, remote: Remote) {
        self.logger.debug("Handling UDP connection");
        tokio::spawn(self.clone().pipe_udp(remote));
        self.logger.debug("UDP connection framed and piped");
    }

    /// `--tcp --udp`: the first byte of the stream says TCP or UDP; a stream without a valid tag is dropped.
    fn handle_tagged(&self, mut remote: Remote) {
        self.logger.debug("Handling TCP+UDP connection");
        let this = self.clone();
        tokio::spawn(async move {
            let kind = match recv_kind(&mut remote, TAG_TIMEOUT).await {
                Ok(kind) => kind,
                Err(e) => return this.logger.warn(&format!("Connection dropped: {e}")),
            };
            this.logger
                .debug(&format!("Tagged {} connection", kind.name()));
            match kind {
                StreamKind::Tcp => this.pipe_tcp(remote).await,
                StreamKind::Udp => this.pipe_udp(remote).await,
            }
        });
    }

    async fn pipe_tcp(self, remote: Remote) {
        let Some(local) = self.target() else { return };
        let opts = self.piper_opts();
        pipe_tcp_server(remote, local, opts, self.stats.clone()).await;
    }

    async fn pipe_udp(self, remote: Remote) {
        let Some(local) = self.target() else { return };
        let (logger, stats) = (self.logger.clone(), self.stats.clone());
        pipe_udp_framed_server(remote, local, logger, stats).await;
    }

    /// Stream that will report its closing to the connection accounting.
    fn watch(&self, connection: DhtConnection, key: String) -> Remote {
        let this = self.clone();
        let close_on_drop = connection.reports_close_on_drop();
        Watched::new(connection.stream, close_on_drop, move || {
            this.disconnected(&key)
        })
    }

    fn piper_opts(&self) -> PiperOpts {
        PiperOpts {
            logger: Some(self.logger.clone()),
            on_destroy: None,
        }
    }

    /// Target address; a port that is invalid by Node rules just closes the connection.
    fn target(&self) -> Option<(String, u16)> {
        let port = to_port(&self.port).ok()?;
        Some((self.host.to_js_string(), port))
    }

    /// Stream closed: at zero connections of the key the record goes away and `Disconnected` is written.
    fn disconnected(&self, key: &str) {
        let mut active = self.active.lock().unwrap();
        let Some(count) = active.get_mut(key) else {
            return;
        };
        *count -= 1;
        if *count > 0 {
            return;
        }
        active.remove(key);
        self.logger.debug(&format!("Disconnected from {key}"));
    }
}
