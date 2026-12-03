//! Sender fix switches via env `UDX_FIX`: comma-separated tokens `pace`, `ackstep`, `rack`, `legacy`.
//! By default (empty or no variable) `pace` and `ackstep` are built in — the C udx behavior; RACK by send order — always.
//! `legacy` — emergency fallback to the previous behavior (timer-based pacer): `pace` and `ackstep` are off.
//! Tokens `pace`, `ackstep` and `rack` are valid and change nothing (accepted so that existing scripts keep working).
//! `ackstep` (send step inline after an ACK packet) works only together with `pace`.
//! Pacer debt is ON by default: the pacer keeps a signed balance, so a send rate below one packet per millisecond holds.
//! This is a deliberate departure from C libudx, whose pacer sends at least one packet per millisecond at any rate
//! (see `docs/spec/deltas.md`). The token `nodebt` turns the debt off and restores the C floor; `legacy` turns it off too.
//! The token `pacerdebt` is valid and changes nothing (accepted so that existing scripts keep working).
//! The debt switch is kept out of `Mode` and read by `pacer_debt()`. Unknown tokens are ignored.
use std::sync::OnceLock;

/// What `UDX_FIX` enables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Mode {
    /// The pacer is refilled on every send attempt before the window check (C `stream_may_send`, udx.c:632-646).
    pub(super) pace: bool,
    /// A send step right after handling an ACK packet (C `send_packets` at the end of `process_packet`, udx.c:1793); only together with `pace`.
    pub(super) ackstep: bool,
}

/// Parsing of the `UDX_FIX` value.
pub(super) fn parse(value: &str) -> Mode {
    let mut mode = Mode {
        pace: true,
        ackstep: true,
    };
    for token in value.split(',').map(str::trim) {
        // Emergency fallback: timer-based pacer and no step after ACK.
        if token == "legacy" {
            mode.pace = false;
            mode.ackstep = false;
        }
    }
    mode
}

/// Mode from the environment; read once.
pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| parse(&std::env::var("UDX_FIX").unwrap_or_default()))
}

/// Pacer debt for a `UDX_FIX` value: on, unless the token `nodebt` or `legacy` is present.
pub(super) fn parse_pacer_debt(value: &str) -> bool {
    !value
        .split(',')
        .map(str::trim)
        .any(|t| t == "nodebt" || t == "legacy")
}

/// Pacer-with-debt switch from the environment; read once. Logs one line at the first read:
/// `debug` for the default (debt on), `info` when it is turned off.
pub(crate) fn pacer_debt() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_pacer_debt(&std::env::var("UDX_FIX").unwrap_or_default());
        if on {
            tracing::debug!("UDX pacer debt on (default)");
        } else {
            tracing::info!("UDX_FIX nodebt: pacer debt off, C floor of one packet per ms");
        }
        on
    })
}

/// Multiplier `k` of the automatic receive window for a `UDX_FIX` value: `rwa` = 2, `rwa2`..`rwa8`; otherwise `None`.
pub(super) fn parse_rwa(value: &str) -> Option<u32> {
    value.split(',').map(str::trim).find_map(|t| {
        let n = t.strip_prefix("rwa")?;
        if n.is_empty() {
            return Some(2);
        }
        n.parse::<u32>()
            .ok()
            .filter(|k| (2..=8).contains(k) && n.len() == 1)
    })
}

/// `rwp` token of `UDX_FIX`: the automatic window also grows by pressure (needs `rwaN`).
pub(super) fn parse_rwp(value: &str) -> bool {
    value.split(',').map(str::trim).any(|t| t == "rwp")
}

/// Pressure growth switch from the environment; read once.
pub(crate) fn rwp_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_rwp(&std::env::var("UDX_FIX").unwrap_or_default());
        if on {
            tracing::info!("UDX_FIX rwp: receive window grows by pressure");
        }
        on
    })
}

/// Seconds `N` of reader rate that limit growth by pressure: token `rwgN`, `N` one digit 0..=8 (0 = no gate).
pub(super) fn parse_rwg(value: &str) -> Option<u32> {
    value.split(',').map(str::trim).find_map(|t| {
        let n = t.strip_prefix("rwg")?;
        n.parse::<u32>().ok().filter(|k| *k <= 8 && n.len() == 1)
    })
}

/// Default seconds of reader rate for the gate of growth by pressure: 4, because with 8 a slow reader got a window above 512 KiB.
pub(crate) const GATE_SECS_DEFAULT: u32 = 4;

/// Gate of growth by pressure from the environment, in seconds of reader rate (0 = off); read once.
pub(crate) fn rwg_secs() -> u32 {
    static SECS: OnceLock<u32> = OnceLock::new();
    *SECS.get_or_init(
        || match parse_rwg(&std::env::var("UDX_FIX").unwrap_or_default()) {
            Some(0) => {
                tracing::info!("UDX_FIX rwg0: growth by pressure has no gate");
                0
            }
            Some(n) => {
                tracing::info!(
                    "UDX_FIX rwg{n}: growth by pressure is limited to {n} s of reader rate"
                );
                n
            }
            None => GATE_SECS_DEFAULT,
        },
    )
}

/// KiB `K` the reader must take over four seconds to free the gate: token `rwtK`, `K` decimal 0..=4096, no sign, no leading zero (0 = gate always acts).
pub(super) fn parse_rwt(value: &str) -> Option<u32> {
    value.split(',').map(str::trim).find_map(|t| {
        let n = t.strip_prefix("rwt")?;
        let plain = n.len() == 1 || !n.starts_with('0');
        n.bytes().all(|c| c.is_ascii_digit()).then_some(())?;
        n.parse::<u32>().ok().filter(|k| *k <= 4096 && plain)
    })
}

/// Default threshold of the gate in KiB: 0, so the gate holds every reader. The crowd rule (`rwcK`) frees a lone fast reader;
/// token `rwtK` sets a threshold for the lab.
pub(crate) const GATE_FAST_DEFAULT: u32 = 0;

/// Threshold of the gate from the environment, in KiB taken over four seconds; read once.
pub(crate) fn rwt_kib() -> u32 {
    static KIB: OnceLock<u32> = OnceLock::new();
    *KIB.get_or_init(
        || match parse_rwt(&std::env::var("UDX_FIX").unwrap_or_default()) {
            Some(0) => {
                tracing::info!("UDX_FIX rwt0: the gate has no fast-reader threshold");
                0
            }
            Some(n) => {
                tracing::info!(
                    "UDX_FIX rwt{n}: the gate is free for a reader that takes {n} KiB in 4 s"
                );
                n
            }
            None => GATE_FAST_DEFAULT,
        },
    )
}

/// KiB `K` of the pool the crowd rule shares between the streams of a node: token `rwcK`, `K` decimal 0..=65536, no sign, no leading zero (0 = rule off).
pub(super) fn parse_rwc(value: &str) -> Option<u32> {
    value.split(',').map(str::trim).find_map(|t| {
        let n = t.strip_prefix("rwc")?;
        let plain = n.len() == 1 || !n.starts_with('0');
        n.bytes().all(|c| c.is_ascii_digit()).then_some(())?;
        n.parse::<u32>().ok().filter(|k| *k <= 65536 && plain)
    })
}

/// Default pool of the crowd rule in KiB: the gate limit is never below this pool divided by the budget holders.
pub(crate) const GATE_POOL_DEFAULT: u32 = 8192;

/// Pool of the crowd rule from the environment, in KiB (0 = rule off); read once.
pub(crate) fn rwc_kib() -> u32 {
    static KIB: OnceLock<u32> = OnceLock::new();
    *KIB.get_or_init(|| match parse_rwc(&std::env::var("UDX_FIX").unwrap_or_default()) {
        Some(0) => {
            tracing::info!("UDX_FIX rwc0: the gate has no crowd rule");
            0
        }
        Some(n) => {
            tracing::info!("UDX_FIX rwc{n}: the gate limit is at least {n} KiB divided by the budget holders");
            n
        }
        None => GATE_POOL_DEFAULT,
    })
}

/// Automatic receive window multiplier from the environment; read once. Logs one line when on.
pub(crate) fn rwa_k() -> Option<u32> {
    static K: OnceLock<Option<u32>> = OnceLock::new();
    *K.get_or_init(|| {
        let k = parse_rwa(&std::env::var("UDX_FIX").unwrap_or_default());
        if let Some(k) = k {
            tracing::info!("UDX_FIX rwa: receive window auto, k={k}");
        }
        k
    })
}

/// Budget in bytes for a `UDX_RECV_BUDGET_KIB` value (KiB, above zero); otherwise `None`.
pub(super) fn parse_budget_kib(value: &str) -> Option<u64> {
    value
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|&k| k > 0)
        .map(|k| k.saturating_mul(1024))
}

/// For the lab: one receive budget for all streams of the process from `UDX_RECV_BUDGET_KIB`, read once. A node
/// that sets its own budget (`set_recv_budget`) replaces it on its streams.
pub(super) fn env_budget() -> Option<std::sync::Arc<crate::RecvBudget>> {
    static B: OnceLock<Option<std::sync::Arc<crate::RecvBudget>>> = OnceLock::new();
    B.get_or_init(|| {
        let bytes = parse_budget_kib(&std::env::var("UDX_RECV_BUDGET_KIB").unwrap_or_default())?;
        tracing::info!("UDX_RECV_BUDGET_KIB: receive budget of the process, {bytes} bytes");
        Some(std::sync::Arc::new(crate::RecvBudget::new(bytes)))
    })
    .clone()
}

#[cfg(test)]
#[path = "fix_tests.rs"]
mod tests;
