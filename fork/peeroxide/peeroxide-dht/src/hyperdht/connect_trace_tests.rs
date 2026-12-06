// The `handshake-trace` line: step, relay (`-` when none) and milliseconds since the step began.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use tracing::Level;

use super::trace;
use crate::messages::Ipv4Peer;

/// Shared buffer the log subscriber writes into.
#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("sink").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Log lines (DEBUG level, no colors) printed by `body`.
fn logged(body: impl FnOnce()) -> Vec<String> {
    let sink = Sink::default();
    let writer = sink.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(Level::DEBUG)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, body);
    let bytes = sink.0.lock().expect("sink").clone();
    let text = String::from_utf8(bytes).expect("utf-8 log");
    text.lines().map(str::to_owned).collect()
}

fn only_line(lines: &[String]) -> &str {
    assert_eq!(lines.len(), 1, "expected one log line: {lines:?}");
    &lines[0]
}

#[tokio::test(start_paused = true)]
async fn trace_line_names_step_relay_and_elapsed_ms() {
    let relay = Ipv4Peer {
        host: "1.2.3.4".into(),
        port: 5678,
    };
    let t0 = Instant::now();
    tokio::time::advance(Duration::from_millis(1234)).await;
    let lines = logged(|| trace("probe", Some(&relay), t0));
    let line = only_line(&lines);
    assert!(line.contains("peeroxide_dht::hyperdht::connect"), "{line}");
    assert!(
        line.contains("handshake-trace: probe relay=1.2.3.4:5678 t_ms=1234"),
        "{line}"
    );
}

#[tokio::test(start_paused = true)]
async fn trace_line_without_relay_prints_a_dash() {
    let t0 = Instant::now();
    let lines = logged(|| trace("probe", None, t0));
    let line = only_line(&lines);
    assert!(line.contains("peeroxide_dht::hyperdht::connect"), "{line}");
    assert!(
        line.contains("handshake-trace: probe relay=- t_ms=0"),
        "{line}"
    );
}
