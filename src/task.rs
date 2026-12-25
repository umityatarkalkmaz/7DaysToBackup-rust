//! Running long operations in the background.
//!
//! The Python version used `QThreadPool` + Qt signals. Here the equivalent is
//! `std::thread` + an `mpsc` channel + a shared cancellation flag.
//!
//! This module deliberately has no `egui` — the wake-up is behind a callback.
//! This keeps the layering rule intact and lets the concurrency logic be
//! tested without opening a window.

use crate::core::OpError;
use crate::core::ops::ProgressSink;
use std::cell::Cell;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The shortest interval between two progress notifications.
///
/// A save can contain tens of thousands of files. Sending a channel message
/// and requesting a repaint for every file creates a loop that spends more
/// time repainting than making progress. ~30 fps is more than enough for
/// visibly smooth progress.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(33);

/// The callback that asks the interface to repaint.
///
/// `ctx.request_repaint()` in production, an empty closure in tests.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Which operation is running. The interface picks its success/error text based on this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Backup,
    Delete,
    Export,
    Import,
    Restore,
}

/// Messages going from the running thread to the interface.
#[derive(Debug)]
enum TaskEvent {
    Progress { done: u64, total: u64 },
    Finished,
    Cancelled,
    Failed(OpError),
}

/// The final result of an operation.
#[derive(Debug)]
pub enum Outcome {
    Success(TaskKind),
    Cancelled,
    Error(OpError),
}

/// The [`ProgressSink`] given to the running thread.
struct ChannelSink {
    sender: Sender<TaskEvent>,
    cancel: Arc<AtomicBool>,
    wake: Wake,
    last_sent: Cell<Instant>,
}

impl ProgressSink for ChannelSink {
    fn tick(&self, done: u64, total: u64) -> Result<(), OpError> {
        // Cancellation is checked on every call: an atomic read is cheap, not
        // a delayed cancellation.
        if self.cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled);
        }

        // Notifications are throttled. The final step is always sent so the
        // progress bar doesn't disappear before reaching 100%.
        if done == total || self.last_sent.get().elapsed() >= PROGRESS_INTERVAL {
            let _ = self.sender.send(TaskEvent::Progress { done, total });
            (self.wake)();
            self.last_sent.set(Instant::now());
        }
        Ok(())
    }
}

/// A window onto a running operation.
pub struct TaskHandle {
    receiver: Receiver<TaskEvent>,
    /// `None` only in tests that build a handle without a thread.
    worker: Option<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    kind: TaskKind,
    cancellable: bool,
    done: u64,
    total: u64,
    /// Whether at least one progress message has arrived. See [`TaskHandle::fraction`].
    reported: bool,
    settled: bool,
}

impl TaskHandle {
    #[must_use]
    pub fn kind(&self) -> TaskKind {
        self.kind
    }

    /// The delete operation can't be cancelled; the interface draws the cancel button accordingly.
    #[must_use]
    pub fn is_cancellable(&self) -> bool {
        self.cancellable
    }

    pub fn cancel(&self) {
        if self.cancellable {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Asks the operation to stop and **waits** until its thread has ended.
    ///
    /// For application exit. When the process ends, threads are killed where
    /// they stand: no destructor runs, and the guards that remove a half-made
    /// copy or put the old save back never fire. An operation that can't be
    /// cancelled (delete) is waited for until it is finished.
    pub fn stop_and_wait(mut self) {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            // A panic was already caught and reported inside the thread.
            let _ = worker.join();
        }
    }

    #[must_use]
    pub fn progress(&self) -> (u64, u64) {
        (self.done, self.total)
    }

    /// The ratio between 0.0 and 1.0 for the progress bar; `None` if not yet known.
    ///
    /// The distinction between `None` and `Some(1.0)` matters. When a single
    /// `f32` was returned, `total` was zero before the first progress message
    /// arrived, and the "empty save, so it's done" rule kicked in and showed
    /// the bar at **100%** right at the start of the job. The interface draws
    /// an indeterminate indicator when it sees `None`.
    ///
    /// If the total really is zero (an empty save), 1.0 is returned — the same
    /// decision as Python's `int(done / total * 100) if total else 100` expression.
    #[must_use]
    pub fn fraction(&self) -> Option<f32> {
        if !self.reported {
            return None;
        }
        if self.total == 0 {
            return Some(1.0);
        }
        // Display-only progress ratio; `done`/`total` are file or save counts
        // that never approach f32's 2^24 exact-integer range in practice.
        #[allow(clippy::cast_precision_loss)]
        Some((self.done as f32 / self.total as f32).clamp(0.0, 1.0))
    }

    /// Drains the channel; returns the result if the operation has finished.
    ///
    /// Designed to be called on every frame: it doesn't block.
    pub fn poll(&mut self) -> Option<Outcome> {
        if self.settled {
            return None;
        }
        loop {
            match self.receiver.try_recv() {
                Ok(TaskEvent::Progress { done, total }) => {
                    self.done = done;
                    self.total = total;
                    self.reported = true;
                }
                Ok(TaskEvent::Finished) => return Some(self.settle(Outcome::Success(self.kind))),
                Ok(TaskEvent::Cancelled) => return Some(self.settle(Outcome::Cancelled)),
                Ok(TaskEvent::Failed(error)) => {
                    return Some(self.settle(Outcome::Error(error)));
                }
                Err(TryRecvError::Empty) => return None,
                // The thread died without sending a single message. Without
                // this branch, the progress window would stay open forever
                // and the app would appear frozen. In Python this couldn't
                // happen because Qt caught the exception and turned it into a
                // `failed` signal.
                Err(TryRecvError::Disconnected) => {
                    return Some(self.settle(Outcome::Error(OpError::WorkerDied)));
                }
            }
        }
    }

    fn settle(&mut self, outcome: Outcome) -> Outcome {
        self.settled = true;
        outcome
    }
}

/// Starts an operation in the background.
pub fn spawn<F>(kind: TaskKind, cancellable: bool, wake: &Wake, work: F) -> TaskHandle
where
    F: FnOnce(&dyn ProgressSink) -> Result<(), OpError> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));

    let worker_cancel = Arc::clone(&cancel);
    let worker_wake = Arc::clone(wake);
    let worker = std::thread::spawn(move || {
        let sink = ChannelSink {
            sender: sender.clone(),
            cancel: worker_cancel,
            wake: Arc::clone(&worker_wake),
            last_sent: Cell::new(Instant::now()),
        };

        // The panic is caught so the user can be shown the real message
        // instead of "ended unexpectedly". A death that can't be caught is
        // still possible; the `Disconnected` branch in `poll` handles that.
        let event = match std::panic::catch_unwind(AssertUnwindSafe(|| work(&sink))) {
            Ok(Ok(())) => TaskEvent::Finished,
            Ok(Err(OpError::Cancelled)) => TaskEvent::Cancelled,
            Ok(Err(error)) => TaskEvent::Failed(error),
            Err(panic) => TaskEvent::Failed(OpError::WorkerPanicked(panic_message(&panic))),
        };

        let _ = sender.send(event);
        worker_wake();
    });

    TaskHandle {
        receiver,
        worker: Some(worker),
        cancel,
        kind,
        cancellable,
        done: 0,
        total: 0,
        reported: false,
        settled: false,
    }
}

fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| (*text).to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown reason".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silent() -> Wake {
        Arc::new(|| {})
    }

    /// Polls until a result arrives. So tests don't depend on thread timing.
    fn wait(handle: &mut TaskHandle) -> Outcome {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(outcome) = handle.poll() {
                return outcome;
            }
            assert!(
                Instant::now() < deadline,
                "the operation did not finish in time"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn successful_work_reports_its_kind() {
        let mut handle = spawn(TaskKind::Backup, true, &silent(), |_sink| Ok(()));
        assert!(matches!(
            wait(&mut handle),
            Outcome::Success(TaskKind::Backup)
        ));
    }

    #[test]
    fn progress_reaches_the_handle() {
        let mut handle = spawn(TaskKind::Export, true, &silent(), |sink| {
            sink.tick(7, 10)?;
            sink.tick(10, 10)?;
            Ok(())
        });
        assert!(matches!(
            wait(&mut handle),
            Outcome::Success(TaskKind::Export)
        ));
        // The final step is sent without getting caught by throttling.
        assert_eq!(handle.progress(), (10, 10));
    }

    #[test]
    fn failure_carries_the_message() {
        let mut handle = spawn(TaskKind::Import, true, &silent(), |_sink| {
            Err(OpError::EmptyArchive)
        });
        match wait(&mut handle) {
            Outcome::Error(error) => assert!(matches!(error, OpError::EmptyArchive), "{error}"),
            other => panic!("expected an error, got: {other:?}"),
        }
    }

    #[test]
    fn cancellation_stops_the_work() {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&cancel_flag);

        let mut handle = spawn(TaskKind::Backup, true, &silent(), move |sink| {
            // Loop until cancelled; tick checks for cancellation on every iteration.
            for step in 0..1_000_000u64 {
                sink.tick(step, 1_000_000)?;
                if step > 10 {
                    observed.store(true, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_micros(50));
            }
            Ok(())
        });

        while !cancel_flag.load(Ordering::Relaxed) {
            handle.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        handle.cancel();

        assert!(matches!(wait(&mut handle), Outcome::Cancelled));
    }

    #[test]
    fn a_non_cancellable_task_ignores_cancel() {
        let mut handle = spawn(TaskKind::Delete, false, &silent(), |sink| {
            sink.tick(1, 1)?;
            Ok(())
        });
        handle.cancel();
        assert!(!handle.cancel.load(Ordering::Relaxed));
        assert!(matches!(
            wait(&mut handle),
            Outcome::Success(TaskKind::Delete)
        ));
    }

    #[test]
    fn stopping_a_task_waits_for_its_cleanup() {
        let cleaned = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&cleaned);
        let handle = spawn(TaskKind::Backup, true, &silent(), move |sink| {
            while sink.tick(0, 1).is_ok() {
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(Duration::from_millis(50));
            observed.store(true, Ordering::Relaxed);
            Err(OpError::Cancelled)
        });

        handle.stop_and_wait();

        assert!(cleaned.load(Ordering::Relaxed));
    }

    #[test]
    fn stopping_a_non_cancellable_task_lets_it_finish() {
        let finished = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&finished);
        let handle = spawn(TaskKind::Delete, false, &silent(), move |sink| {
            std::thread::sleep(Duration::from_millis(50));
            sink.tick(1, 1)?;
            observed.store(true, Ordering::Relaxed);
            Ok(())
        });

        handle.stop_and_wait();

        assert!(finished.load(Ordering::Relaxed));
    }

    #[test]
    fn a_panicking_task_surfaces_as_an_error_rather_than_hanging() {
        let mut handle = spawn(TaskKind::Backup, true, &silent(), |_sink| {
            panic!("a bug in the core");
        });
        match wait(&mut handle) {
            Outcome::Error(OpError::WorkerPanicked(detail)) => {
                assert!(detail.contains("a bug in the core"), "{detail}");
            }
            other => panic!("expected a panic report, got: {other:?}"),
        }
    }

    #[test]
    fn a_silent_death_surfaces_as_an_error() {
        // Drops the channel without ever sending a message, simulating a
        // thread dying without notice. Without this branch, the interface
        // would wait forever.
        let (sender, receiver) = mpsc::channel();
        drop(sender);

        let mut handle = TaskHandle {
            receiver,
            worker: None,
            cancel: Arc::new(AtomicBool::new(false)),
            kind: TaskKind::Import,
            cancellable: true,
            done: 0,
            total: 0,
            reported: false,
            settled: false,
        };

        assert!(matches!(
            handle.poll(),
            Some(Outcome::Error(OpError::WorkerDied))
        ));
    }

    #[test]
    fn poll_is_idempotent_once_settled() {
        let mut handle = spawn(TaskKind::Backup, true, &silent(), |_sink| Ok(()));
        assert!(matches!(
            wait(&mut handle),
            Outcome::Success(TaskKind::Backup)
        ));
        assert!(handle.poll().is_none());
    }

    #[test]
    fn fraction_is_unknown_until_the_first_report() {
        // Regression: when a single `f32` was returned, `total` was zero
        // before the first message arrived, the "empty save" rule kicked in,
        // and the progress bar showed 100% right at the start of the job.
        let mut handle = spawn(TaskKind::Backup, true, &silent(), |_sink| Ok(()));
        assert_eq!(handle.fraction(), None);

        handle.reported = true;
        assert_eq!(
            handle.fraction(),
            Some(1.0),
            "an empty save counts as complete"
        );

        handle.done = 1;
        handle.total = 4;
        assert_eq!(handle.fraction(), Some(0.25));
    }

    #[test]
    fn the_wake_callback_fires() {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = Arc::clone(&count);
        let wake: Wake = Arc::new(move || {
            observed.fetch_add(1, Ordering::Relaxed);
        });

        let mut handle = spawn(TaskKind::Backup, true, &wake, |sink| {
            sink.tick(1, 1)?;
            Ok(())
        });
        wait(&mut handle);

        // At least once for progress, and once more for completion.
        assert!(count.load(Ordering::Relaxed) >= 2);
    }
}
