// Port extension (absent in JS): idle deadline for a reader, used under `--safe-mode`.
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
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

/// Writes to `inner`; fails with `TimedOut` when one write or flush makes no progress for `idle`. `None` — no deadline.
/// The timer starts when a call first returns `Pending`-bound work and stops when the call completes, so a slow disk
/// read between two writes does not count.
pub(crate) struct IdleWrite<'a, W> {
    inner: &'a mut W,
    idle: Option<Duration>,
    timer: Pin<Box<Sleep>>,
    armed: bool,
}

impl<'a, W> IdleWrite<'a, W> {
    pub(crate) fn new(inner: &'a mut W, idle: Option<Duration>) -> Self {
        let timer = Box::pin(sleep(idle.unwrap_or(Duration::from_secs(1))));
        IdleWrite {
            inner,
            idle,
            timer,
            armed: false,
        }
    }

    fn guard<T>(&mut self, cx: &mut Context<'_>, r: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        let Some(idle) = self.idle else {
            return r;
        };
        if r.is_ready() {
            self.armed = false;
            return r;
        }
        if !self.armed {
            self.timer.as_mut().reset(Instant::now() + idle);
            self.armed = true;
        }
        match self.timer.as_mut().poll(cx) {
            Poll::Ready(()) => {
                self.armed = false;
                Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for IdleWrite<'_, W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let r = Pin::new(&mut *this.inner).poll_write(cx, buf);
        this.guard(cx, r)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let r = Pin::new(&mut *this.inner).poll_flush(cx);
        this.guard(cx, r)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let r = Pin::new(&mut *this.inner).poll_shutdown(cx);
        this.guard(cx, r)
    }
}

#[cfg(test)]
#[path = "idle_tests.rs"]
mod tests;
