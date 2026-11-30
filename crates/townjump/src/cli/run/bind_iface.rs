// Port extension (absent in JS): `--bind-iface <name|auto>` pins every UDP socket of the process to one network interface.
// Why: under a full-tunnel VPN the default route leads into a tunnel device that does not carry hole punching; a socket
// bound to the physical interface bypasses the tunnel. The hook below is installed in libudx before any DHT is created.
// See also: bind_iface/routes.rs (finding the default interface), bind_iface_tests.rs; run.rs calls `setup` and `watch`.
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::OnceLock;
use std::time::Duration;

use townjump_dht_peeroxide::set_bind_hook;
use townjump_jsval::JsValue;

mod routes;

pub(crate) use routes::default_interface;

/// How often `auto` re-reads the default interface.
pub(super) const WATCH_EVERY: Duration = Duration::from_secs(5);

/// What the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Choice {
    /// The interface of the default route, ignoring tunnel devices.
    Auto,
    Name(String),
}

/// The interface all sockets are bound to (the libudx hook is a plain function, so it reads this global).
struct Target {
    name: String,
    index: u32,
}

static TARGET: OnceLock<Target> = OnceLock::new();

const USAGE: &str = "--bind-iface needs an interface name or `auto`";

/// Reads `--bind-iface`: `None` — not given (or `--no-bind-iface`), the behaviour does not change at all.
pub(crate) fn parse_choice(args: &JsValue) -> Result<Option<Choice>, String> {
    match args.get("bind-iface").ok().flatten() {
        None | Some(JsValue::Bool(false)) => Ok(None),
        Some(JsValue::String(text)) if text == "auto" => Ok(Some(Choice::Auto)),
        Some(JsValue::String(text)) if !text.is_empty() => Ok(Some(Choice::Name(text.clone()))),
        Some(_) => Err(USAGE.to_owned()),
    }
}

/// Resolves the choice, installs the socket hook and, for `auto`, returns the interface to watch.
pub(super) fn setup(choice: &Choice) -> Result<Option<String>, String> {
    let (name, auto) = match choice {
        Choice::Auto => (default_interface()?, true),
        Choice::Name(name) => (name.clone(), false),
    };
    let index = interface_index(&name).map_err(|e| format!("--bind-iface {name}: {e}"))?;
    probe(&name, index).map_err(|e| format!("--bind-iface {name}: {e}"))?;
    let _ = TARGET.set(Target {
        name: name.clone(),
        index,
    });
    set_bind_hook(hook);
    Ok(auto.then_some(name))
}

/// Resolves when the default interface is no longer `current`: returns the line for the log.
pub(super) async fn watch(
    current: String,
    every: Duration,
    detect: impl Fn() -> Result<String, String>,
) -> String {
    loop {
        tokio::time::sleep(every).await;
        match detect() {
            Ok(now) if now == current => {}
            Ok(now) => {
                return format!("default interface changed from {current} to {now}; exiting");
            }
            Err(why) => return format!("default interface {current} is gone ({why}); exiting"),
        }
    }
}

fn hook(addr: SocketAddr) -> io::Result<UdpSocket> {
    let target = TARGET
        .get()
        .ok_or_else(|| io::Error::other("--bind-iface target is not set"))?;
    bind_to(&target.name, target.index, addr)
}

/// A bound UDP socket whose traffic goes only through the interface.
pub(crate) fn bind_to(name: &str, index: u32, addr: SocketAddr) -> io::Result<UdpSocket> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use socket2::{Domain, Protocol, Socket, Type};
        let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
        pin(&socket, name, index, addr.is_ipv6())?;
        socket.bind(&addr.into())?;
        Ok(socket.into())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (name, index, addr);
        Err(unsupported())
    }
}

#[cfg(target_os = "macos")]
fn pin(socket: &socket2::Socket, _name: &str, index: u32, v6: bool) -> io::Result<()> {
    let index = std::num::NonZeroU32::new(index);
    if v6 {
        socket.bind_device_by_index_v6(index)
    } else {
        socket.bind_device_by_index_v4(index)
    }
}

#[cfg(target_os = "linux")]
fn pin(socket: &socket2::Socket, name: &str, _index: u32, _v6: bool) -> io::Result<()> {
    socket.bind_device(Some(name.as_bytes()))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "--bind-iface is supported on macOS and Linux only",
    )
}

/// Fails at startup (not on the first socket) when the interface cannot be used.
fn probe(name: &str, index: u32) -> io::Result<()> {
    bind_to(name, index, SocketAddr::from(([0, 0, 0, 0], 0))).map(drop)
}

/// The kernel index of an interface by name.
pub(crate) fn interface_index(name: &str) -> io::Result<u32> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let found = if_addrs::get_if_addrs()?
            .into_iter()
            .find(|i| i.name == name)
            .and_then(|i| i.index);
        found.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("no such network interface `{name}`"),
            )
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = name;
        Err(unsupported())
    }
}

#[cfg(test)]
#[path = "bind_iface_tests.rs"]
mod tests;
