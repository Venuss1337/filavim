//! Nonblocking producers with queue-age/size observation. Size estimates describe
//! payload volume, not retained heap bytes (Rope and Arc storage can be shared).
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default)]
pub struct Snapshot {
    pub depth: usize,
    pub approximate_bytes: usize,
    pub oldest_age: Duration,
    pub peak_depth: usize,
    pub peak_approximate_bytes: usize,
    pub worst_age: Duration,
}

#[derive(Default)]
struct State {
    serial: u64,
    pending: BTreeMap<u64, (Instant, usize)>,
    bytes: usize,
    peak: usize,
    peak_bytes: usize,
    worst_age: Duration,
    overflowed: bool,
}

impl State {
    fn reserve(&mut self, bytes: usize) -> u64 {
        self.serial += 1;
        self.pending.insert(self.serial, (Instant::now(), bytes));
        self.bytes += bytes;
        self.peak_bytes = self.peak_bytes.max(self.bytes);
        self.peak = self.peak.max(self.pending.len());
        self.serial
    }
}

#[derive(Clone, Default)]
pub struct Metrics(Arc<Mutex<State>>);

impl Metrics {
    pub fn snapshot(&self) -> Snapshot {
        let state = self.0.lock().unwrap();
        Snapshot {
            depth: state.pending.len(),
            approximate_bytes: state.bytes,
            oldest_age: state
                .pending
                .first_key_value()
                .map_or(Duration::ZERO, |(_, (at, _))| at.elapsed()),
            peak_depth: state.peak,
            peak_approximate_bytes: state.peak_bytes,
            worst_age: state.worst_age,
        }
    }

    fn remove(&self, id: u64) {
        let mut state = self.0.lock().unwrap();
        if let Some((at, bytes)) = state.pending.remove(&id) {
            state.bytes -= bytes;
            state.worst_age = state.worst_age.max(at.elapsed());
        }
    }
}

#[derive(Clone, Copy)]
struct QueueLimits {
    messages: usize,
    payload_bytes: usize,
}

pub struct Sender<T> {
    tx: mpsc::Sender<(u64, T)>,
    metrics: Metrics,
    limits: Option<QueueLimits>,
    on_overflow: Option<fn() -> T>,
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            metrics: self.metrics.clone(),
            limits: self.limits,
            on_overflow: self.on_overflow,
        }
    }
}

pub struct Receiver<T> {
    rx: mpsc::Receiver<(u64, T)>,
    metrics: Metrics,
}

#[cfg(test)]
pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    make_channel(None, None)
}

pub fn bounded<T>(
    depth: usize,
    bytes: usize,
    on_overflow: Option<fn() -> T>,
) -> (Sender<T>, Receiver<T>) {
    let limits = QueueLimits {
        messages: depth,
        payload_bytes: bytes,
    };
    make_channel(Some(limits), on_overflow)
}

fn make_channel<T>(
    limits: Option<QueueLimits>,
    on_overflow: Option<fn() -> T>,
) -> (Sender<T>, Receiver<T>) {
    let (tx, rx) = mpsc::channel();
    let metrics = Metrics::default();
    (
        Sender {
            tx,
            metrics: metrics.clone(),
            limits,
            on_overflow,
        },
        Receiver { rx, metrics },
    )
}

impl<T> Sender<T> {
    pub fn metrics(&self) -> Metrics {
        self.metrics.clone()
    }

    pub fn send(&self, value: T) -> Result<(), mpsc::SendError<T>> {
        self.send_sized(value, 0)
    }

    pub fn send_sized(&self, value: T, bytes: usize) -> Result<(), mpsc::SendError<T>> {
        let mut state = self.metrics.0.lock().unwrap();
        if state.overflowed {
            return Err(mpsc::SendError(value));
        }
        if self.limits.is_some_and(|limits| {
            state.pending.len() >= limits.messages
                || state.bytes.saturating_add(bytes) > limits.payload_bytes
        }) {
            state.overflowed = true;
            // Release the lock before send_terminal reacquires it.
            drop(state);
            if let Some(signal) = self.on_overflow {
                let _ = self.send_terminal(signal());
            }
            return Err(mpsc::SendError(value));
        }

        let id = state.reserve(bytes);
        drop(state);
        self.send_reserved(id, value)
    }

    /// Deliver a control message even after ordinary admission has closed.
    pub fn send_terminal(&self, value: T) -> Result<(), mpsc::SendError<T>> {
        let id = self.metrics.0.lock().unwrap().reserve(0);
        self.send_reserved(id, value)
    }

    pub fn overflowed(&self) -> bool {
        self.metrics.0.lock().unwrap().overflowed
    }

    fn send_reserved(&self, id: u64, value: T) -> Result<(), mpsc::SendError<T>> {
        self.tx.send((id, value)).map_err(|e| {
            self.metrics.remove(id);
            let (_, unsent_value) = e.0;
            mpsc::SendError(unsent_value)
        })
    }
}

impl<T> Receiver<T> {
    pub fn overflowed(&self) -> bool {
        self.metrics.0.lock().unwrap().overflowed
    }

    fn take(&self, (id, value): (u64, T)) -> T {
        self.metrics.remove(id);
        value
    }

    pub fn recv_timeout(&self, wait: Duration) -> Result<T, mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(wait).map(|v| self.take(v))
    }

    pub fn try_recv(&self) -> Result<T, mpsc::TryRecvError> {
        self.rx.try_recv().map(|v| self.take(v))
    }

    pub fn try_iter(&self) -> impl Iterator<Item = T> + '_ {
        std::iter::from_fn(|| self.try_recv().ok())
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        let mut state = self.metrics.0.lock().unwrap();
        state.pending.clear();
        state.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_closes_admission_and_delivers_one_control_message() {
        let (tx, rx) = bounded(2, 15, Some(|| 99));
        tx.send_sized(1, 10).unwrap();
        assert!(tx.send_sized(2, 6).is_err());
        assert!(tx.send(3).is_err());
        assert!(rx.overflowed());
        assert_eq!(rx.try_recv().unwrap(), 1);
        assert_eq!(rx.try_recv().unwrap(), 99);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn terminal_delivery_bypasses_a_full_queue_without_an_overflow_callback() {
        let (sender, receiver) = bounded(1, 0, None);
        let other_sender = sender.clone();
        sender.send(1).unwrap();
        assert_eq!(other_sender.send(2).unwrap_err().0, 2);
        sender.send_terminal(3).unwrap();
        assert_eq!(receiver.try_iter().collect::<Vec<_>>(), vec![1, 3]);
        assert!(other_sender.send(4).is_err());
    }

    #[test]
    fn queued_volume_age_and_disconnect_are_accounted() {
        let (tx, rx) = channel();
        let metrics = tx.metrics();
        tx.send_sized(1, 20).unwrap();
        tx.send_sized(2, 30).unwrap();
        assert_eq!(metrics.snapshot().depth, 2);
        assert_eq!(metrics.snapshot().approximate_bytes, 50);
        assert_eq!(rx.try_recv().unwrap(), 1);
        assert_eq!(metrics.snapshot().approximate_bytes, 30);
        assert_eq!(rx.try_recv().unwrap(), 2);
        assert_eq!(metrics.snapshot().oldest_age, Duration::ZERO);
        drop(rx);
        assert!(tx.send_sized(3, 100).is_err());
        assert_eq!(metrics.snapshot().depth, 0);
    }
}
