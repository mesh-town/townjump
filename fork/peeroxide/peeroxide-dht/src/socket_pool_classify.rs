//! Classification of inbound datagrams on a holepunch socket (which lane gets them); the pool is in `socket_pool.rs`.

use crate::messages::{Command, Message};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InboundClass {
    Holepunch,
    UdxFrame,
    DhtResponse,
    DhtRequest,
    Drop,
}

/// Classify an inbound datagram on a holepunch socket. UDX frames are
/// libudx's responsibility (demuxed before they reach this lane) so they
/// are dropped defensively; `decode_message` parses the rest. Responses go
/// to the reply lane, internal PING requests to the request lane, and
/// everything else is dropped.
pub(crate) fn classify_inbound(buf: &[u8]) -> InboundClass {
    if buf.len() <= 1 {
        return InboundClass::Holepunch;
    }
    if buf.len() >= 20 && buf[0] == 0xFF {
        return InboundClass::UdxFrame;
    }
    match crate::messages::decode_message(buf) {
        Ok(Message::Response(_)) => InboundClass::DhtResponse,
        Ok(Message::Request(r)) if r.internal && r.command == Command::Ping as u64 => {
            InboundClass::DhtRequest
        }
        _ => InboundClass::Drop,
    }
}
