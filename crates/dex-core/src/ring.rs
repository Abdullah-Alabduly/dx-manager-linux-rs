//! Lock-free bounded ring buffer with **drop-oldest backpressure** for sub-16ms media streaming.
//!
//! Guarantees zero hot-path heap allocations after creation and prevents stale frame queuing.

use crossbeam_queue::ArrayQueue;
use std::sync::atomic::{AtomicU64, Ordering};

/// Bounded MPMC/SPSC ring buffer that evicts the oldest entry when full instead of blocking
/// or allowing queue latency to accumulate.
pub struct DropOldestRing<T> {
    queue: ArrayQueue<T>,
    dropped: AtomicU64,
}

impl<T> DropOldestRing<T> {
    /// Create a pre-allocated ring buffer with fixed `capacity` (minimum 1).
    pub fn new(capacity: usize) -> Self {
        Self {
            queue: ArrayQueue::new(capacity.max(1)),
            dropped: AtomicU64::new(0),
        }
    }

    /// Push `item`, evicting and returning the oldest item if the ring is full so the caller
    /// can immediately recycle its backing memory into a frame pool without deallocating.
    #[inline]
    pub fn push_drop_oldest(&self, mut item: T) -> Option<T> {
        let mut evicted = None;
        loop {
            match self.queue.push(item) {
                Ok(()) => return evicted,
                Err(returned) => {
                    item = returned;
                    if let Some(old) = self.queue.pop() {
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                        evicted = Some(old);
                    }
                }
            }
        }
    }

    /// Pop the oldest queued item, if any.
    #[inline]
    pub fn pop(&self) -> Option<T> {
        self.queue.pop()
    }

    /// Drain all older items and return only the newest available item (ideal for renderers
    /// catching up after a VSync hiccup). Returns `(latest, discarded_count)`.
    #[inline]
    pub fn pop_latest_with_recycle<F>(&self, mut on_discard: F) -> (Option<T>, u64)
    where
        F: FnMut(T),
    {
        let mut latest = match self.queue.pop() {
            Some(first) => first,
            None => return (None, 0),
        };
        let mut discarded = 0u64;
        while let Some(newer) = self.queue.pop() {
            on_discard(latest);
            latest = newer;
            discarded += 1;
        }
        if discarded > 0 {
            self.dropped.fetch_add(discarded, Ordering::Relaxed);
        }
        (Some(latest), discarded)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.queue.capacity()
    }

    /// Total number of items evicted due to backpressure since creation.
    #[inline]
    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_when_full() {
        let ring = DropOldestRing::new(2);
        assert_eq!(ring.push_drop_oldest(1), None);
        assert_eq!(ring.push_drop_oldest(2), None);
        assert_eq!(ring.push_drop_oldest(3), Some(1));
        assert_eq!(ring.push_drop_oldest(4), Some(2));
        assert_eq!(ring.dropped_count(), 2);
        assert_eq!(ring.pop(), Some(3));
        assert_eq!(ring.pop(), Some(4));
        assert_eq!(ring.pop(), None);
    }

    #[test]
    fn pop_latest_recycles_stale_frames() {
        let ring = DropOldestRing::new(4);
        ring.push_drop_oldest(10);
        ring.push_drop_oldest(20);
        ring.push_drop_oldest(30);
        let mut recycled = Vec::new();
        let (latest, dropped) = ring.pop_latest_with_recycle(|x| recycled.push(x));
        assert_eq!(latest, Some(30));
        assert_eq!(dropped, 2);
        assert_eq!(recycled, vec![10, 20]);
    }
}
