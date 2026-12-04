// townjump extension (not in Holesail): the meaning of the `udp` flag and of the `udp` field of the DHT record.
// Related: record.rs (`record_json`), townjump-pipe/src/mux.rs (the stream tag used in `Both` mode).
use crate::value::JsValue;

/// What a server forwards and a client listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// `udp` is absent or falsy (Holesail TCP).
    Tcp,
    /// `udp` is truthy (Holesail UDP; the string `'false'` is truthy too, as in JS).
    Udp,
    /// `udp` is exactly the string `both`: TCP and UDP on the same port. Every DHT stream starts with one tag byte
    /// that says which of the two it carries; Holesail peers do not understand it.
    Both,
}

impl Transport {
    /// Classifies a flag value.
    pub fn of(udp: Option<&JsValue>) -> Transport {
        match udp {
            Some(JsValue::String(s)) if s == "both" => Transport::Both,
            Some(v) if v.truthy() => Transport::Udp,
            _ => Transport::Tcp,
        }
    }

    /// Classifies the `udp` field of a DHT record. `Both` needs the `tagged: true` marker that only a townjump
    /// server writes; `"udp":"both"` without it comes from a Holesail server, where it is a plain truthy `udp`.
    pub fn of_record(udp: Option<&JsValue>, tagged: Option<&JsValue>) -> Transport {
        match Transport::of(udp) {
            Transport::Both if tagged == Some(&JsValue::Bool(true)) => Transport::Both,
            Transport::Both => Transport::Udp,
            other => other,
        }
    }

    /// The `protocol` string of `info` and `--lookup`: `tcp`, `udp` or `tcp+udp`.
    pub fn label(self) -> &'static str {
        match self {
            Transport::Tcp => "tcp",
            Transport::Udp => "udp",
            Transport::Both => "tcp+udp",
        }
    }

    /// Does this side handle TCP connections.
    pub fn has_tcp(self) -> bool {
        self != Transport::Udp
    }

    /// Does this side handle UDP datagrams.
    pub fn has_udp(self) -> bool {
        self != Transport::Tcp
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
