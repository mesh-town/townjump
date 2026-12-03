// Port extension (absent in JS): idle deadline for a reader, used under `--safe-mode`.
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::{Instant, Sleep, sleep};

/// Reads from `inner`; fails with `TimedOut` when no new byte arrives for `idle`. `None` — no deadline.
pub(crate) struct IdleRead<'a, R> {
    inner: &'a mut R,
    idle: Option<Duration>,
    timer: Pin<Box<Sleep>>,
}

impl<'a, R> IdleRead<'a, R> {
    pub(crate) fn new(inner: &'a mut R, idle: Option<Duration>) -> Self {
        let timer = Box::pin(sleep(idle.unwrap_or(Duration::from_secs(1))));
        IdleRead { inner, idle, timer }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for IdleRead<'_, R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let before = buf.filled().len();
        match Pin::new(&mut *this.inner).poll_read(cx, buf) {
            Poll::Ready(r) => {
                if let Some(idle) = this.idle
                    && buf.filled().len() > before
                {
                    this.timer.as_mut().reset(Instant::now() + idle);
                }
                Poll::Ready(r)
            }
            Poll::Pending if this.idle.is_some() => match this.timer.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(Err(io::ErrorKind::TimedOut.into())),
                Poll::Pending => Poll::Pending,
            },
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
#[path = "idle_tests.rs"]
mod tests;
