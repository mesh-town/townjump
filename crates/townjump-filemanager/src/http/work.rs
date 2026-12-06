// Test-only counter of bytes moved or scanned while parsing; keeps the parser cost linear.

#[cfg(test)]
thread_local! {
    static WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Adds `n` bytes of copying or scanning to the counter (tests only).
#[cfg(test)]
pub(crate) fn add(n: usize) {
    WORK.with(|w| w.set(w.get() + n));
}

#[cfg(not(test))]
#[inline]
pub(crate) fn add(_n: usize) {}

/// Returns the counter and resets it.
#[cfg(test)]
pub(crate) fn take() -> usize {
    WORK.with(|w| w.replace(0))
}
