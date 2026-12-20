//! The download speed limit (Settings, Downloads; #36).
//!
//! A [`Source`] wrapper that paces objects as they arrive: each fetched
//! object books its share of time at the limit, and the fetch returns only
//! once its slot has come. Concurrent fetches share one clock, so the
//! average over a few objects stays at the limit however many run at once.
//! The limit is read at every object, so a change in Settings applies to a
//! running download straight away; `0` means no limit.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_engine::download::{ObjectKey, Source, SourceError};
use tokio::time::Instant;

pub struct Throttled<S> {
    inner: S,
    /// Bytes per second; `0` for no limit.
    limit: Arc<AtomicU64>,
    /// When the bytes booked so far have all been paid for.
    next: Mutex<Option<Instant>>,
}

impl<S> Throttled<S> {
    pub fn new(inner: S, limit: Arc<AtomicU64>) -> Self {
        Self {
            inner,
            limit,
            next: Mutex::new(None),
        }
    }

    /// Books `bytes` at `limit` and returns when they are paid for.
    fn book(&self, bytes: u64, limit: u64, now: Instant) -> Instant {
        let cost = Duration::from_secs_f64(bytes as f64 / limit as f64);
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        // Idle time isn't saved up: a pause doesn't buy a burst afterwards.
        let start = next.filter(|n| *n > now).unwrap_or(now);
        let done = start + cost;
        *next = Some(done);
        done
    }
}

impl<S: Source> Source for Throttled<S> {
    async fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> Result<(), SourceError> {
        self.inner.fetch(key, buf, limit).await?;
        let rate = self.limit.load(Ordering::Relaxed);
        if rate > 0 {
            let until = self.book(buf.len() as u64, rate, Instant::now());
            tokio::time::sleep_until(until).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(usize);

    impl Source for Fixed {
        async fn fetch(
            &self,
            _key: &ObjectKey,
            buf: &mut Vec<u8>,
            _limit: u64,
        ) -> Result<(), SourceError> {
            buf.clear();
            buf.resize(self.0, 0);
            Ok(())
        }
    }

    fn key() -> ObjectKey {
        ObjectKey::parse("chunks/test").unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn objects_are_paced_at_the_limit() {
        let limit = Arc::new(AtomicU64::new(1000));
        let source = Throttled::new(Fixed(500), limit.clone());
        let start = Instant::now();
        let mut buf = Vec::new();
        for _ in 0..4 {
            source.fetch(&key(), &mut buf, 1 << 20).await.unwrap();
        }
        // 2,000 bytes at 1,000 bytes a second.
        assert_eq!(start.elapsed(), Duration::from_secs(2));

        // Turning the limit off applies to the next object.
        limit.store(0, Ordering::Relaxed);
        let before = Instant::now();
        source.fetch(&key(), &mut buf, 1 << 20).await.unwrap();
        assert_eq!(before.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn idle_time_is_not_saved_up() {
        let limit = Arc::new(AtomicU64::new(1000));
        let source = Throttled::new(Fixed(1000), limit);
        let mut buf = Vec::new();
        source.fetch(&key(), &mut buf, 1 << 20).await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        let before = Instant::now();
        source.fetch(&key(), &mut buf, 1 << 20).await.unwrap();
        assert_eq!(before.elapsed(), Duration::from_secs(1));
    }
}
