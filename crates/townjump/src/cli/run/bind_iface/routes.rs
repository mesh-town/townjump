// Finding the interface of the default route, skipping tunnel devices.
// macOS: the `default` rows of `netstat -rn -f inet` (a VPN adds `0/1` and `128/1` rows that lead into the tunnel and
// can make `route get default` answer with the tunnel; the `default` row itself stays on the physical interface,
// merely marked interface-scoped `I`). Linux: `/proc/net/route`.

/// Device names that are tunnels, never a physical way out.
pub(crate) fn is_tunnel(name: &str) -> bool {
    ["utun", "tun", "ipsec", "wg", "ppp"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// The interface of the default route; the error says why there is none.
pub(crate) fn default_interface() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/sbin/netstat")
            .args(["-rn", "-f", "inet"])
            .output()
            .map_err(|e| format!("cannot run netstat: {e}"))?;
        pick_netstat(&String::from_utf8_lossy(&out.stdout))
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/net/route")
            .map_err(|e| format!("cannot read /proc/net/route: {e}"))?;
        pick_proc_route(&text)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Err("--bind-iface is supported on macOS and Linux only".to_owned())
    }
}

const NONE: &str = "no default route through a physical interface";

/// `netstat -rn -f inet` text → interface. Rows `default <gateway> <flags> <netif> …` that are not tunnels; a row with
/// a gateway and without the interface-scope flag `I` wins, then a gateway row, then any.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn pick_netstat(text: &str) -> Result<String, String> {
    let mut best: Option<(u8, &str)> = None;
    for row in text.lines() {
        let cols: Vec<&str> = row.split_whitespace().collect();
        let [dest, _gateway, flags, netif, ..] = cols[..] else {
            continue;
        };
        if dest != "default" || is_tunnel(netif) {
            continue;
        }
        let rank = match (flags.contains('G'), flags.contains('I')) {
            (true, false) => 0,
            (true, true) => 1,
            _ => 2,
        };
        if best.is_none_or(|(r, _)| rank < r) {
            best = Some((rank, netif));
        }
    }
    best.map(|(_, name)| name.to_owned())
        .ok_or_else(|| NONE.to_owned())
}

/// `/proc/net/route` text → interface: destination and mask zero, route up, not a tunnel, the lowest metric.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn pick_proc_route(text: &str) -> Result<String, String> {
    let mut best: Option<(u32, &str)> = None;
    for row in text.lines().skip(1) {
        let cols: Vec<&str> = row.split_whitespace().collect();
        let [name, dest, _gw, flags, _ref, _use, metric, mask, ..] = cols[..] else {
            continue;
        };
        let up = u32::from_str_radix(flags, 16).is_ok_and(|f| f & 1 != 0);
        let zero = |hex: &str| u32::from_str_radix(hex, 16) == Ok(0);
        if !(up && zero(dest) && zero(mask)) || is_tunnel(name) {
            continue;
        }
        let metric = metric.parse().unwrap_or(u32::MAX);
        if best.is_none_or(|(m, _)| metric < m) {
            best = Some((metric, name));
        }
    }
    best.map(|(_, name)| name.to_owned())
        .ok_or_else(|| NONE.to_owned())
}
