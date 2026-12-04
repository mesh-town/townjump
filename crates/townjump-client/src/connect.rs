// JS: holesail-client/index.js:HolesailClient.connect, handleTCP, handleUDP; order and merge as in client.md «connect(options)».
// Related: client.rs (rest of the API). The local port is bound inside `connect`, a bind error goes to `Fatal`.
// `--tcp --udp` (townjump only): a TCP and a UDP proxy on the same port, every DHT stream starts with a tag
// (townjump-pipe/src/mux.rs).
use crate::{args::ConnectArgs, client::HolesailClient, error::ClientError};
use std::{future::Future, io, pin::Pin, sync::Arc};
use townjump_dht::{ConnectOpts, Dht, Duplex};
use townjump_jsval::{ClientNotice, JsValue, Transport, client_transport, json, nullish, to_port};
pub use townjump_pipe::BOTH_WARNING;
use townjump_pipe::{
    PipeStats, PiperOpts, StreamKind, TcpProxy, UdpProxy, create_tcp_proxy,
    create_udp_framed_proxy, send_kind,
};

/// Result of merging the flags with the DHT record.
#[derive(Debug, Clone)]
pub struct Merged {
    pub port: JsValue,
    pub host: JsValue,
    pub transport: Transport,
    /// Set when the client does not follow its `udp` flag, or follows the record against it.
    pub notice: Option<ClientNotice>,
}

/// Text of a client notice; the CLI prints it in the terminal, the logger gets it as a WARN.
pub fn notice_text(notice: ClientNotice) -> &'static str {
    match notice {
        ClientNotice::ServerTcpOnly => {
            "the server forwards TCP only; the client ignores --tcp --udp"
        }
        ClientNotice::ServerUdpOnly => {
            "the server forwards UDP only; the client ignores --tcp --udp"
        }
        ClientNotice::ServerBoth => {
            "the server forwards TCP and UDP; the client ignores its --udp flag and uses both"
        }
    }
}

/// Local entry point of the client; closed in `destroy`.
pub enum Proxy {
    Tcp(TcpProxy),
    Udp(UdpProxy),
    /// `--tcp --udp`: the same port number for TCP and UDP.
    Both(TcpProxy, UdpProxy),
}

impl Proxy {
    /// Stops accepting and waits until the sockets are actually released.
    pub async fn close(self) {
        let tasks = match self {
            Proxy::Tcp(p) => vec![p.task],
            Proxy::Udp(p) => vec![p.task],
            Proxy::Both(tcp, udp) => vec![tcp.task, udp.task],
        };
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
    }
}

type Link = Pin<Box<dyn Future<Output = io::Result<Box<dyn Duplex>>> + Send>>;

impl<D: Dht> HolesailClient<D> {
    /// The notice of the last `connect`: the text of a mismatch between the `udp` flag and the record.
    pub fn notice(&self) -> Option<&'static str> {
        self.merged.as_ref()?.notice.map(notice_text)
    }

    /// Order as in client.md; returns after the local port is bound, a bind error goes to `Fatal`.
    pub async fn connect(&mut self, args: ConnectArgs) -> Result<(), ClientError> {
        self.logger.info(&format!(
            "Connecting to key: {}, secure: {}",
            self.shown_key(),
            self.secure
        ));
        let data = self.read_record().await?;
        let merged = merge(&args, &data)?;
        if let Some(notice) = merged.notice {
            self.logger.warn(notice_text(notice));
        }
        self.merged = Some(merged.clone());
        self.state = Some("waiting");
        self.start_proxy(&merged).await
    }

    /// The private-mode secret never reaches the log: only its fingerprint.
    fn shown_key(&self) -> String {
        if self.secure {
            return townjump_keys::fingerprint(&self.key);
        }
        self.key.clone()
    }

    /// `dhtData`: the parsed record or `{}`; invalid JSON is an error.
    async fn read_record(&self) -> Result<JsValue, ClientError> {
        let Some(record) = self.get().await? else {
            self.logger.warn("No DHT data retrieved");
            return Ok(JsValue::Object(Vec::new()));
        };
        let data = JsValue::parse_json(&String::from_utf8_lossy(&record.value))?;
        let shown = json::stringify(&data).unwrap_or_default();
        self.logger.debug(&format!("Retrieved DHT data: {shown}"));
        Ok(data)
    }

    async fn start_proxy(&mut self, m: &Merged) -> Result<(), ClientError> {
        let listen = (m.host.to_js_string(), to_port(&m.port)?);
        let bound = match m.transport {
            Transport::Tcp => self.bind_tcp(&listen, None).await.map(Proxy::Tcp),
            Transport::Udp => self.bind_udp(&listen, None).await.map(Proxy::Udp),
            Transport::Both => self.bind_both(&listen).await,
        };
        match bound {
            Ok(proxy) => self.proxy = Some(proxy),
            Err(err) => {
                self.fatal.raise(bind_message(&err, &listen));
                return Ok(());
            }
        }
        self.state = Some("listening");
        let suffix = match m.transport {
            Transport::Tcp => "",
            Transport::Udp => " for UDP",
            Transport::Both => " for TCP and UDP",
        };
        self.logger.info(&format!(
            "Proxy listening on {}:{}{suffix}",
            listen.0,
            m.port.to_js_string()
        ));
        if m.transport == Transport::Both {
            self.logger.warn(townjump_pipe::BOTH_WARNING);
        }
        Ok(())
    }

    /// TCP first; with port 0 the UDP socket takes the port the system gave to TCP. A UDP bind error releases TCP.
    async fn bind_both(&self, listen: &(String, u16)) -> io::Result<Proxy> {
        let tcp = self.bind_tcp(listen, Some(StreamKind::Tcp)).await?;
        let udp_listen = (listen.0.clone(), tcp.local_addr.port());
        match self.bind_udp(&udp_listen, Some(StreamKind::Udp)).await {
            Ok(udp) => Ok(Proxy::Both(tcp, udp)),
            Err(err) => {
                Proxy::Tcp(tcp).close().await;
                Err(err)
            }
        }
    }

    /// `tag`: `Some` in `--tcp --udp` mode, written first into every new DHT stream.
    async fn bind_tcp(
        &self,
        listen: &(String, u16),
        tag: Option<StreamKind>,
    ) -> io::Result<TcpProxy> {
        self.logger.debug("Handling TCP connection");
        let opts = PiperOpts {
            logger: Some(self.logger.clone()),
            on_destroy: None,
        };
        let connect = self.connector(
            ConnectOpts {
                reusable_socket: true,
                ..Default::default()
            },
            tag,
        );
        let proxy = create_tcp_proxy(
            listen.clone(),
            connect,
            opts,
            Arc::new(PipeStats::default()),
        );
        proxy.await
    }

    async fn bind_udp(
        &self,
        listen: &(String, u16),
        tag: Option<StreamKind>,
    ) -> io::Result<UdpProxy> {
        self.logger.debug("Handling UDP connection");
        let connect = self.connector(ConnectOpts::default(), tag);
        create_udp_framed_proxy(listen.clone(), connect, self.logger.clone()).await
    }

    /// `() => dht.connect(publicKey, opts)`: a new DHT connection for each local one; with `tag` the stream
    /// starts with the tag byte.
    fn connector(
        &self,
        opts: ConnectOpts,
        tag: Option<StreamKind>,
    ) -> impl Fn() -> Link + Send + Sync + 'static {
        let (dht, key) = (self.dht.clone(), self.public_key);
        move || {
            let (dht, opts) = (dht.clone(), opts.clone());
            Box::pin(async move {
                let conn = dht.connect(key, opts).await.map_err(io::Error::other)?;
                let mut stream = conn.stream;
                if let Some(kind) = tag {
                    send_kind(&mut stream, kind).await?;
                }
                Ok(stream)
            })
        }
    }
}

/// `options.x ?? dhtData.x ?? fallback`; the mode by `client_transport`.
fn merge(args: &ConnectArgs, data: &JsValue) -> Result<Merged, ClientError> {
    let port = nullish(args.port.as_ref(), data.get("port")?);
    let host = nullish(args.host.as_ref(), data.get("host")?);
    let has_record = data.get("port")?.is_some_and(|p| *p != JsValue::Null);
    let flag = nullish(args.udp.as_ref(), None);
    let (transport, notice) =
        client_transport(flag, data.get("udp")?, data.get("tagged")?, has_record);
    Ok(Merged {
        port: port.cloned().unwrap_or(JsValue::Number(8989.0)),
        host: host.cloned().unwrap_or(JsValue::String("127.0.0.1".into())),
        transport,
        notice,
    })
}

/// Text of the `listen` error as in Node (`listen EADDRINUSE: address already in use host:port`).
fn bind_message(err: &io::Error, listen: &(String, u16)) -> String {
    let (code, text) = match err.kind() {
        io::ErrorKind::AddrInUse => ("EADDRINUSE", "address already in use"),
        io::ErrorKind::AddrNotAvailable => ("EADDRNOTAVAIL", "address not available"),
        _ => return err.to_string(),
    };
    format!("listen {code}: {text} {}:{}", listen.0, listen.1)
}
