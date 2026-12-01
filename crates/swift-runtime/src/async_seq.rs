//! Async sequences: AsyncStream with map and filter.
//!
//! A real Swift `AsyncStream` yields values from a continuation
//! and suspends the consumer between them. This one is backed by
//! a channel: the continuation sends, `next` blocks until a value
//! arrives or the stream finishes. `map` and `filter` pump a
//! source stream through a worker thread into a new stream, so
//! the transformed sequence is lazy in the same sense: values
//! flow one at a time instead of being collected first.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

/// The producing end of an `AsyncStream`.
pub struct AsyncStreamContinuation<T> {
    sender: Sender<Option<T>>,
}

impl<T> AsyncStreamContinuation<T> {
    /// Yield one value to the consumer.
    pub fn yield_value(&self, value: T) {
        let _ = self.sender.send(Some(value));
    }

    /// End the stream. Values already yielded still arrive first.
    pub fn finish(self) {
        let _ = self.sender.send(None);
    }
}

/// A stream of values, consumed one at a time.
pub struct AsyncStream<T> {
    receiver: Receiver<Option<T>>,
}

impl<T: Send + 'static> AsyncStream<T> {
    /// Create a stream and its continuation.
    pub fn new() -> (Self, AsyncStreamContinuation<T>) {
        let (sender, receiver) = channel();
        (
            Self { receiver },
            AsyncStreamContinuation { sender },
        )
    }

    /// The next value, or None when the stream finished.
    pub fn next(&mut self) -> Option<T> {
        self.receiver.recv().ok().flatten()
    }

    /// Collect every remaining value until the stream finishes.
    pub fn collect_all(mut self) -> Vec<T> {
        let mut out = Vec::new();
        while let Some(value) = self.next() {
            out.push(value);
        }
        out
    }

    /// A new stream with `f` applied to each value, pumped
    /// through a worker thread as values arrive.
    pub fn map<U: Send + 'static, F: Fn(T) -> U + Send + 'static>(
        self,
        f: F,
    ) -> AsyncStream<U> {
        let (out, continuation) = AsyncStream::new();
        thread::spawn(move || {
            let mut source = self;
            while let Some(value) = source.next() {
                continuation.yield_value(f(value));
            }
            continuation.finish();
        });
        out
    }

    /// A new stream keeping only values `predicate` accepts.
    pub fn filter<F: Fn(&T) -> bool + Send + 'static>(self, predicate: F) -> AsyncStream<T> {
        let (out, continuation) = AsyncStream::new();
        thread::spawn(move || {
            let mut source = self;
            while let Some(value) = source.next() {
                if predicate(&value) {
                    continuation.yield_value(value);
                }
            }
            continuation.finish();
        });
        out
    }
}

/// A stream built from a fixed list, for tests and canned data.
pub fn stream_of<T: Send + 'static>(values: Vec<T>) -> AsyncStream<T> {
    let (stream, continuation) = AsyncStream::new();
    thread::spawn(move || {
        for value in values {
            continuation.yield_value(value);
        }
        continuation.finish();
    });
    stream
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_yields_in_order_then_ends() {
        let (mut stream, continuation) = AsyncStream::new();
        let handle = thread::spawn(move || {
            for i in 1..=5 {
                continuation.yield_value(i);
            }
            continuation.finish();
        });
        let mut seen = Vec::new();
        while let Some(v) = stream.next() {
            seen.push(v);
        }
        assert_eq!(seen, vec![1, 2, 3, 4, 5]);
        assert_eq!(stream.next(), None);
        handle.join().unwrap();
    }

    #[test]
    fn map_and_filter_compose() {
        let values: Vec<i64> = (0..42).collect();
        let result = stream_of(values)
            .filter(|v| v % 2 == 0)
            .map(|v| v * 2)
            .collect_all();
        assert_eq!(result.len(), 21);
        assert_eq!(result[0], 0);
        assert_eq!(result[20], 80);
        assert_eq!(result.iter().sum::<i64>(), 840);
    }

    #[test]
    fn empty_stream_collects_to_empty() {
        let stream = stream_of::<i64>(Vec::new());
        assert!(stream.collect_all().is_empty());
    }
}
