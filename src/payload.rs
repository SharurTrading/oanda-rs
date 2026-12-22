// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Opt-in capture of response bodies and stream records exactly as they arrived.
//!
//! Capture puts bytes into a bounded queue that the caller drains. Adding to the queue never
//! waits for room. The only caller code it can run is the waker of a task waiting in
//! [`PayloadReceiver::recv`], outside the queue's lock.

use crate::{Error, Operation, RequestID, Result, Supplied};
use futures_util::StreamExt;
use std::{
    collections::LinkedList,
    fmt, mem,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Notify;

/// Fixed charge per queued payload, covering its queue node, its metadata and the loss marker
/// that can follow it, so that empty bodies are bounded too.
const ENTRY_OVERHEAD: usize = 512;

/// How much of a body or stream record [`Payload::body`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PayloadCompleteness {
    /// The whole body or record.
    Complete,
    /// It exceeded this client's size limit. The bytes are the prefix within the limit.
    TooLarge,
    /// The connection failed, timed out or ended, or the stream generation ended, before it
    /// was complete. The bytes are what this client had already read; more may have reached
    /// this machine.
    Interrupted,
    /// The caller dropped the call, or dropped or closed the stream, before it was complete.
    /// The bytes are what this client had already read; more may have reached this machine.
    Abandoned,
    /// This client does not read the body of a redirect (3xx) or a rate limit (429), so
    /// there are no bytes.
    NotRead,
}

/// Where a record sits in a captured stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct StreamPosition {
    /// The stream this record came from: 1 for the first stream opened through one capture,
    /// and one more for each later one. A reopened stream is a new generation.
    pub generation: u64,
    /// The record's place in its generation, counted from 0 in arrival order. Heartbeats and
    /// records that cannot be decoded are counted; blank lines are not records.
    pub record: u64,
}

/// Payloads that did not fit in the capture queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PayloadLoss {
    /// How many consecutive payloads were dropped here.
    pub payloads: u64,
    /// The total length of their bodies in bytes.
    pub bytes: u64,
}

/// One item from a [`PayloadReceiver`].
#[derive(Debug)]
#[non_exhaustive]
pub enum PayloadEvent {
    /// A captured body or stream record.
    Payload(Payload),
    /// Payloads were dropped at exactly this place because the queue was full.
    Lost(PayloadLoss),
}

/// What every payload from one HTTP response has in common.
pub(crate) struct PayloadHead {
    operation: Operation,
    path: String,
    status: u16,
    request_id: Supplied<RequestID>,
}

impl PayloadHead {
    /// The bytes one payload with this head is charged against the queue's bound.
    fn cost(&self, body: usize) -> usize {
        let request_id = self.request_id.decoded().map_or(0, |id| id.as_str().len());
        body.saturating_add(self.path.len())
            .saturating_add(request_id)
            .saturating_add(ENTRY_OVERHEAD)
    }
}

/// The exact bytes of one response body or stream record, and where they came from.
///
/// The bytes are the body after HTTP transfer decoding, before any JSON decoding, so fields
/// this crate does not model and the original spelling of numbers are preserved. A stream
/// record excludes the `\n` or `\r\n` that ended it.
///
/// This crate enables no HTTP compression. If another crate in the build enables one of
/// `reqwest`'s compression features, the bytes are the decompressed body.
///
/// Bodies and paths contain account identifiers, balances, orders and trades: store and
/// share them accordingly. `Debug` prints neither. The bearer token, request headers,
/// request body and response headers other than `RequestID` are never part of a payload.
#[derive(Clone)]
pub struct Payload {
    head: Arc<PayloadHead>,
    position: Option<StreamPosition>,
    completeness: PayloadCompleteness,
    body: Box<[u8]>,
}

impl Payload {
    /// The client operation that was answered.
    #[must_use]
    pub fn operation(&self) -> Operation {
        self.head.operation
    }

    /// The percent-encoded request path, which names the account and any order, trade,
    /// position or transaction.
    ///
    /// The host and the query are left out on purpose; the caller already knows what it
    /// asked for.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.head.path
    }

    /// The HTTP status. For a stream record, the status that opened the stream.
    #[must_use]
    pub fn status(&self) -> u16 {
        self.head.status
    }

    /// OANDA's `RequestID` response header as supplied evidence. For a stream record, the
    /// one that arrived when the stream opened.
    #[must_use]
    pub fn request_id(&self) -> &Supplied<RequestID> {
        &self.head.request_id
    }

    /// The record's place in its stream, or `None` for a REST response or a refused stream open.
    #[must_use]
    pub fn stream_position(&self) -> Option<StreamPosition> {
        self.position
    }

    /// Whether [`body`](Self::body) is everything OANDA sent for this response or record.
    #[must_use]
    pub fn completeness(&self) -> PayloadCompleteness {
        self.completeness
    }

    /// The bytes as they arrived.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Take the bytes without copying them.
    #[must_use]
    pub fn into_body(self) -> Vec<u8> {
        self.body.into_vec()
    }

    fn cost(&self) -> usize {
        self.head.cost(self.body.len())
    }
}

impl fmt::Debug for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Payload")
            .field("operation", &self.head.operation)
            .field("status", &self.head.status)
            .field("request_id", &self.head.request_id)
            .field("stream_position", &self.position)
            .field("completeness", &self.completeness)
            .field("body_len", &self.body.len())
            .finish_non_exhaustive()
    }
}

// Each node is freed as its entry leaves, so a drained burst leaves no memory behind that the
// bound does not count, and adding an entry never moves the others while the lock is held.
#[allow(clippy::linkedlist)]
type Entries = LinkedList<PayloadEvent>;

struct State {
    entries: Entries,
    held: usize,
    receiver_open: bool,
    sources_open: bool,
}

struct Queue {
    max_bytes: usize,
    state: Mutex<State>,
    ready: Notify,
}

impl Queue {
    /// Every critical section is a short, synchronous change to plain values that runs no
    /// caller code and leaves them consistent, so a poisoned lock is recovered, not reported.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The bytes held once `cost` more are added, if they fit.
    fn held_with(&self, state: &State, cost: usize) -> Option<usize> {
        state
            .held
            .checked_add(cost)
            .filter(|held| *held <= self.max_bytes)
    }

    /// Whether a payload would be accepted now. A payload that does not fit is recorded as
    /// lost here, so that its caller never builds it.
    fn admits(&self, cost: usize, body: usize) -> bool {
        let mut state = self.state();
        if !state.receiver_open {
            return false;
        }
        if self.held_with(&state, cost).is_some() {
            return true;
        }
        state.lose(body);
        drop(state);
        self.ready.notify_one();
        false
    }

    /// Add a payload, or record its loss when another took its room since it was admitted.
    fn push(&self, payload: Payload) {
        let mut state = self.state();
        if !state.receiver_open {
            return;
        }
        let refused = if let Some(held) = self.held_with(&state, payload.cost()) {
            state.held = held;
            state.entries.push_back(PayloadEvent::Payload(payload));
            None
        } else {
            state.lose(payload.body.len());
            Some(payload)
        };
        drop(state);
        self.ready.notify_one();
        drop(refused);
    }
}

impl State {
    /// Record a loss at the end of the queue, merging it with one already there.
    fn lose(&mut self, body: usize) {
        let bytes = u64::try_from(body).unwrap_or(u64::MAX);
        if let Some(PayloadEvent::Lost(loss)) = self.entries.back_mut() {
            loss.payloads = loss.payloads.saturating_add(1);
            loss.bytes = loss.bytes.saturating_add(bytes);
        } else {
            self.entries
                .push_back(PayloadEvent::Lost(PayloadLoss { payloads: 1, bytes }));
        }
    }

    fn pop(&mut self) -> Option<PayloadEvent> {
        let event = self.entries.pop_front()?;
        if let PayloadEvent::Payload(payload) = &event {
            self.held = self.held.saturating_sub(payload.cost());
        }
        Some(event)
    }
}

/// The receiving end of a payload capture, made by
/// [`Client::with_payload_capture`](crate::Client::with_payload_capture).
///
/// Dropping it frees everything queued and stops the capture; requests are unaffected.
pub struct PayloadReceiver {
    queue: Arc<Queue>,
}

impl PayloadReceiver {
    /// Wait for the next payload or loss.
    ///
    /// Returns `None` once every capturing client handle, call and stream is gone and the
    /// queue is empty. Cancelling the returned future loses nothing.
    ///
    /// A payload wakes the task waiting here from inside the call or stream that delivered it,
    /// so that task's waker must neither block nor panic. Tokio's wakers only schedule the task.
    pub async fn recv(&mut self) -> Option<PayloadEvent> {
        loop {
            {
                let mut state = self.queue.state();
                if let Some(event) = state.pop() {
                    return Some(event);
                }
                if !state.sources_open {
                    return None;
                }
            }
            self.queue.ready.notified().await;
        }
    }

    /// Take the next payload or loss if one is queued now.
    ///
    /// A call's payload is queued before the call returns, so this finds it without waiting.
    /// Act on the call's result rather than on its payload: see
    /// [`Client::with_payload_capture`](crate::Client::with_payload_capture).
    pub fn try_recv(&mut self) -> Option<PayloadEvent> {
        self.queue.state().pop()
    }
}

impl fmt::Debug for PayloadReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PayloadReceiver")
            .field("max_bytes", &self.queue.max_bytes)
            .finish_non_exhaustive()
    }
}

impl Drop for PayloadReceiver {
    fn drop(&mut self) {
        let mut state = self.queue.state();
        state.receiver_open = false;
        state.held = 0;
        let entries = mem::take(&mut state.entries);
        drop(state);
        drop(entries);
    }
}

/// The sending end, shared by a capturing client's clones, calls and streams.
pub(crate) struct PayloadSink {
    queue: Arc<Queue>,
    generations: AtomicU64,
}

impl PayloadSink {
    pub(crate) fn channel(max_bytes: usize) -> Result<(Arc<Self>, PayloadReceiver)> {
        if max_bytes == 0 {
            return Err(Error::InvalidInput(
                "payload capture limit must be positive".into(),
            ));
        }
        let queue = Arc::new(Queue {
            max_bytes,
            state: Mutex::new(State {
                entries: Entries::new(),
                held: 0,
                receiver_open: true,
                sources_open: true,
            }),
            ready: Notify::new(),
        });
        let receiver = PayloadReceiver {
            queue: Arc::clone(&queue),
        };
        Ok((
            Arc::new(Self {
                queue,
                generations: AtomicU64::new(0),
            }),
            receiver,
        ))
    }
}

impl Drop for PayloadSink {
    fn drop(&mut self) {
        self.queue.state().sources_open = false;
        self.queue.ready.notify_one();
    }
}

/// One HTTP response being captured.
pub(crate) struct Recording {
    sink: Arc<PayloadSink>,
    head: Arc<PayloadHead>,
}

impl Recording {
    /// `path` may carry a query, which is never kept.
    pub(crate) fn new(
        sink: &Arc<PayloadSink>,
        operation: Operation,
        path: &str,
        status: u16,
        request_id: Supplied<RequestID>,
    ) -> Self {
        Self {
            sink: Arc::clone(sink),
            head: Arc::new(PayloadHead {
                operation,
                path: path.split('?').next().unwrap_or(path).to_owned(),
                status,
                request_id,
            }),
        }
    }

    /// Queue one payload. `body` is only called when there is room for its `len` bytes.
    fn deliver(
        &self,
        position: Option<StreamPosition>,
        completeness: PayloadCompleteness,
        len: usize,
        body: impl FnOnce() -> Box<[u8]>,
    ) {
        if !self.sink.queue.admits(self.head.cost(len), len) {
            return;
        }
        self.sink.queue.push(Payload {
            head: Arc::clone(&self.head),
            position,
            completeness,
            body: body(),
        });
    }
}

/// A response body, bounded while it is read and delivered to any capture when dropped.
///
/// Delivering on drop covers every way out of a call: success, rejection, a failed read or
/// decode, and cancellation.
pub(crate) struct ResponseBody {
    bytes: Vec<u8>,
    completeness: PayloadCompleteness,
    recording: Option<Recording>,
}

impl ResponseBody {
    pub(crate) fn new(recording: Option<Recording>) -> Self {
        Self {
            bytes: Vec::new(),
            completeness: PayloadCompleteness::NotRead,
            recording,
        }
    }

    /// Read the whole body, keeping at most `max` bytes.
    pub(crate) async fn read(&mut self, response: reqwest::Response, max: usize) -> Result<&[u8]> {
        self.completeness = PayloadCompleteness::Abandoned;
        let mut stream = response.bytes_stream();
        while let Some(next) = stream.next().await {
            let chunk = next.map_err(|error| {
                self.completeness = PayloadCompleteness::Interrupted;
                Error::Transport(error.to_string())
            })?;
            if self.bytes.len().saturating_add(chunk.len()) > max {
                self.completeness = PayloadCompleteness::TooLarge;
                if self.recording.is_some() {
                    let room = max.saturating_sub(self.bytes.len());
                    self.bytes.extend(chunk.iter().take(room));
                }
                return Err(Error::ResponseTooLarge);
            }
            self.bytes.extend_from_slice(&chunk);
        }
        self.completeness = PayloadCompleteness::Complete;
        Ok(&self.bytes)
    }
}

impl Drop for ResponseBody {
    fn drop(&mut self) {
        if let Some(recording) = &self.recording {
            let bytes = mem::take(&mut self.bytes);
            recording.deliver(None, self.completeness, bytes.len(), || {
                bytes.into_boxed_slice()
            });
        }
    }
}

/// The capture of one stream generation.
pub(crate) struct RecordCapture {
    recording: Recording,
    generation: u64,
    next_record: u64,
}

impl RecordCapture {
    pub(crate) fn new(recording: Recording) -> Self {
        let earlier = recording.sink.generations.fetch_add(1, Ordering::Relaxed);
        Self {
            recording,
            generation: earlier.saturating_add(1),
            next_record: 0,
        }
    }

    pub(crate) fn record(&mut self, bytes: &[u8], completeness: PayloadCompleteness) {
        let position = StreamPosition {
            generation: self.generation,
            record: self.next_record,
        };
        self.next_record = self.next_record.saturating_add(1);
        self.recording
            .deliver(Some(position), completeness, bytes.len(), || bytes.into());
    }
}

#[cfg(test)]
// Poisoning a lock requires a panic, and fixture failures are clearer as panics;
// production paths never panic.
#[allow(clippy::expect_used, clippy::panic)]
pub(crate) mod tests {
    use super::*;
    use crate::test_support::unblocked;
    use futures_util::FutureExt;

    /// A recording and its receiver, for tests that capture without a server.
    pub(crate) fn recording(max_bytes: usize) -> (Recording, PayloadReceiver) {
        let (sink, receiver) = PayloadSink::channel(max_bytes).expect("capture");
        let recording = Recording::new(
            &sink,
            Operation::StreamTransactions,
            "/v3/accounts/fixture/transactions/stream",
            200,
            Supplied::Absent,
        );
        (recording, receiver)
    }

    fn push(recording: &Recording, body: &[u8]) {
        recording.deliver(None, PayloadCompleteness::Complete, body.len(), || {
            body.into()
        });
    }

    fn summary(event: Option<PayloadEvent>) -> String {
        match event {
            Some(PayloadEvent::Payload(payload)) => {
                String::from_utf8(payload.into_body()).expect("fixture text")
            }
            Some(PayloadEvent::Lost(loss)) => format!("lost {} of {}", loss.payloads, loss.bytes),
            None => "none".into(),
        }
    }

    /// The task's output, failing if it is never woken.
    async fn in_time<T>(task: tokio::task::JoinHandle<T>) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("the receiver was never woken")
            .expect("receiver task")
    }

    /// The charge for one body on the fixture path, whose length is 40.
    const fn charge(body: usize) -> usize {
        body + 40 + 512
    }

    #[test]
    fn the_queue_is_bounded_keeps_what_it_accepted_and_marks_each_loss_in_place() {
        unblocked(|| async {
            let (recording, mut receiver) = recording(charge(3) + charge(3));
            push(&recording, b"one");
            push(&recording, b"12345678901234567890");
            push(&recording, b"1234567890");
            push(&recording, b"two");
            push(&recording, b"late");
            assert_eq!(summary(receiver.try_recv()), "one");
            push(&recording, b"six");
            assert_eq!(summary(receiver.try_recv()), "lost 2 of 30");
            assert_eq!(summary(receiver.try_recv()), "two");
            assert_eq!(summary(receiver.try_recv()), "lost 1 of 4");
            assert_eq!(summary(receiver.try_recv()), "six");
            assert_eq!(summary(receiver.try_recv()), "none");
        });
    }

    #[test]
    fn empty_bodies_are_charged_too() {
        unblocked(|| async {
            let (recording, mut receiver) = recording(charge(0) * 3);
            for _ in 0..1000 {
                push(&recording, b"");
            }
            for _ in 0..3 {
                assert_eq!(summary(receiver.try_recv()), "");
            }
            assert_eq!(summary(receiver.try_recv()), "lost 997 of 0");
            assert_eq!(summary(receiver.try_recv()), "none");
        });
    }

    #[test]
    fn the_fixed_charge_covers_every_allocation_a_payload_brings() {
        // Naming the list keeps this arithmetic true: storage that kept spare slots after a
        // burst would hold memory nothing is charged for.
        #[allow(clippy::linkedlist)]
        fn node<T>(_: &std::collections::LinkedList<T>) -> usize {
            size_of::<(T, [usize; 2])>()
        }
        let (recording, _receiver) = recording(1);
        let node = node(&recording.sink.queue.state().entries);
        let metadata = size_of::<PayloadHead>() + 2 * size_of::<usize>();
        // Two nodes, for the payload and a loss marker after it, the metadata, and the three
        // separately charged texts and bytes, each with a generous allocator header.
        let fixed = 2 * node + metadata + 6 * 24;
        assert!(fixed <= ENTRY_OVERHEAD, "{fixed}");
    }

    #[test]
    fn a_payload_that_cannot_be_queued_is_never_copied() {
        unblocked(|| async {
            let (full, mut receiver) = recording(charge(3));
            push(&full, b"one");
            full.deliver(None, PayloadCompleteness::Complete, 1000, || {
                panic!("copied a payload that a full queue refuses")
            });
            assert_eq!(summary(receiver.try_recv()), "one");
            assert_eq!(summary(receiver.try_recv()), "lost 1 of 1000");
            assert_eq!(summary(receiver.try_recv()), "none");
            drop(receiver);
            full.deliver(None, PayloadCompleteness::Complete, 1, || {
                panic!("copied a payload that nobody can receive")
            });
        });
    }

    #[test]
    fn a_payload_whose_room_is_taken_while_it_is_copied_is_reported_lost() {
        unblocked(|| async {
            let (recording, mut receiver) = recording(charge(3));
            recording.deliver(None, PayloadCompleteness::Complete, 3, || {
                push(&recording, b"two");
                b"one".as_slice().into()
            });
            assert_eq!(summary(receiver.try_recv()), "two");
            assert_eq!(summary(receiver.try_recv()), "lost 1 of 3");
            assert_eq!(summary(receiver.try_recv()), "none");
        });
    }

    #[test]
    fn a_loss_alone_wakes_a_waiting_receiver() {
        unblocked(|| async {
            let (recording, mut receiver) = recording(1);
            let waiting = tokio::spawn(async move { summary(receiver.recv().await) });
            tokio::task::yield_now().await;
            push(&recording, b"too large");
            assert_eq!(in_time(waiting).await, "lost 1 of 9");
        });
    }

    #[test]
    fn a_zero_limit_is_refused() {
        assert!(matches!(
            PayloadSink::channel(0),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn dropping_the_receiver_frees_the_queue_and_stops_the_capture() {
        let (recording, receiver) = recording(usize::MAX);
        push(&recording, b"queued");
        let queue = Arc::clone(&recording.sink.queue);
        drop(receiver);
        push(&recording, b"later");
        let state = queue.state();
        assert!(state.entries.is_empty());
        assert_eq!(state.held, 0);
    }

    #[test]
    fn a_poisoned_queue_keeps_its_payloads_and_still_accepts_more() {
        let (recording, mut receiver) = recording(usize::MAX);
        push(&recording, b"before");
        let queue = Arc::clone(&recording.sink.queue);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = queue.state();
            panic!("poison the lock");
        }));
        assert!(result.is_err());
        assert!(queue.state.is_poisoned());
        push(&recording, b"after");
        assert_eq!(summary(receiver.try_recv()), "before");
        assert_eq!(summary(receiver.try_recv()), "after");
    }

    #[tokio::test]
    async fn receiving_wakes_for_payloads_survives_cancellation_and_ends_with_the_sources() {
        let (recording, mut receiver) = recording(usize::MAX);
        assert!(receiver.recv().now_or_never().is_none());
        let waiting = tokio::spawn(async move {
            let first = summary(receiver.recv().await);
            (first, receiver)
        });
        tokio::task::yield_now().await;
        push(&recording, b"woken");
        let (first, mut receiver) = in_time(waiting).await;
        assert_eq!(first, "woken");
        push(&recording, b"last");
        let ending = tokio::spawn(async move {
            let last = summary(receiver.recv().await);
            (last, summary(receiver.recv().await))
        });
        tokio::task::yield_now().await;
        drop(recording);
        assert_eq!(
            in_time(ending).await,
            ("last".to_owned(), "none".to_owned())
        );
    }

    #[test]
    fn debug_shows_neither_the_body_nor_the_path() {
        let (recording, mut receiver) = recording(usize::MAX);
        push(&recording, b"sensitive-body");
        assert!(!format!("{receiver:?}").contains("sensitive-body"));
        let event = receiver.try_recv().expect("payload");
        let text = format!("{event:?}");
        assert!(!text.contains("sensitive-body"), "{text}");
        assert!(!text.contains("/v3/accounts"), "{text}");
        assert!(text.contains("body_len: 14"), "{text}");
    }
}
