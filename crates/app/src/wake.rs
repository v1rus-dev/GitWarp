//! A small unbounded channel whose receiver waits in an async task.
//!
//! Any thread may send; the send wakes the task that awaits
//! [`WakeReceiver::recv`] or [`WakeReceiver::recv_batch`], so nobody has to
//! poll on a timer.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

struct State<T> {
    queue: VecDeque<T>,
    /// The receiver's task, while it waits.
    waker: Option<Waker>,
    senders: usize,
    receiver_alive: bool,
}

/// Wakers and items are always run or dropped outside this lock: they are
/// foreign code that may come back to the channel.
struct Shared<T>(Mutex<State<T>>);

impl<T> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        match self.0.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

pub(crate) struct WakeSender<T>(Arc<Shared<T>>);

pub(crate) struct WakeReceiver<T>(Arc<Shared<T>>);

pub(crate) fn channel<T>() -> (WakeSender<T>, WakeReceiver<T>) {
    let shared = Arc::new(Shared(Mutex::new(State {
        queue: VecDeque::new(),
        waker: None,
        senders: 1,
        receiver_alive: true,
    })));
    (WakeSender(shared.clone()), WakeReceiver(shared))
}

impl<T> WakeSender<T> {
    /// Queues `item` and wakes the receiver; gives it back once the receiver
    /// is gone.
    pub(crate) fn send(&self, item: T) -> Result<(), T> {
        let waker = {
            let mut state = self.0.lock();
            if !state.receiver_alive {
                return Err(item);
            }
            state.queue.push_back(item);
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        Ok(())
    }
}

impl<T> Clone for WakeSender<T> {
    fn clone(&self) -> Self {
        self.0.lock().senders += 1;
        Self(self.0.clone())
    }
}

impl<T> Drop for WakeSender<T> {
    fn drop(&mut self) {
        let waker = {
            let mut state = self.0.lock();
            state.senders -= 1;
            if state.senders > 0 {
                return;
            }
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> WakeReceiver<T> {
    /// The next item, waiting for one; `None` once every sender is gone and
    /// the queue is empty.
    pub(crate) async fn recv(&mut self) -> Option<T> {
        self.wait_for(VecDeque::pop_front).await
    }

    /// Like [`Self::recv`], but takes everything that is queued by then.
    pub(crate) async fn recv_batch(&mut self) -> Option<Vec<T>> {
        self.wait_for(|queue| (!queue.is_empty()).then(|| std::mem::take(queue)))
            .await
            .map(Vec::from)
    }

    /// Waits until `take` finds something in the queue, or no sender is left.
    async fn wait_for<R>(&mut self, take: impl Fn(&mut VecDeque<T>) -> Option<R>) -> Option<R> {
        poll_fn(|cx| {
            let waker = cx.waker().clone();
            // Dropped after the lock is released.
            let _previous;
            let mut state = self.0.lock();
            if let Some(taken) = take(&mut state.queue) {
                return Poll::Ready(Some(taken));
            }
            if state.senders == 0 {
                return Poll::Ready(None);
            }
            _previous = state.waker.replace(waker);
            Poll::Pending
        })
        .await
    }

    /// The next item that is already queued.
    #[cfg(test)]
    pub(crate) fn try_recv(&mut self) -> Option<T> {
        self.0.lock().queue.pop_front()
    }
}

impl<T> Drop for WakeReceiver<T> {
    fn drop(&mut self) {
        let _dropped = {
            let mut state = self.0.lock();
            state.receiver_alive = false;
            (std::mem::take(&mut state.queue), state.waker.take())
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::task::{Context, Wake};
    use std::thread::{self, Thread};

    /// Unparks the thread that runs [`block_on`].
    struct Unpark {
        thread: Thread,
        wakes: AtomicUsize,
    }

    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.wakes.fetch_add(1, Ordering::SeqCst);
            self.thread.unpark();
        }
    }

    /// Runs `future` here, polling again only after a wake. `pending` is told
    /// each time it has to wait.
    fn block_on<F: Future>(future: F, pending: impl Fn()) -> F::Output {
        let mut future = pin!(future);
        let unpark = Arc::new(Unpark {
            thread: thread::current(),
            wakes: AtomicUsize::new(0),
        });
        let waker = Waker::from(unpark.clone());
        let mut cx = Context::from_waker(&waker);
        let mut seen = 0;
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return output;
            }
            pending();
            while unpark.wakes.load(Ordering::SeqCst) == seen {
                thread::park();
            }
            seen = unpark.wakes.load(Ordering::SeqCst);
        }
    }

    #[test]
    fn an_item_from_another_thread_wakes_a_pending_receiver() {
        let (tx, mut rx) = channel();
        let (waiting, is_waiting) = mpsc::channel();
        let sender = thread::spawn(move || {
            // Only once the receiver really waits.
            is_waiting.recv().unwrap();
            tx.send(7).unwrap();
            tx
        });
        let got = block_on(rx.recv(), || waiting.send(()).unwrap());
        assert_eq!(got, Some(7));
        drop(sender.join().unwrap());
    }

    #[test]
    fn items_keep_their_order() {
        let (tx, mut rx) = channel();
        let other = tx.clone();
        tx.send(1).unwrap();
        other.send(2).unwrap();
        tx.send(3).unwrap();
        for expected in 1..=3 {
            assert_eq!(block_on(rx.recv(), || panic!("queued")), Some(expected));
        }
    }

    #[test]
    fn the_queue_is_drained_before_the_end() {
        let (tx, mut rx) = channel();
        let other = tx.clone();
        tx.send("last").unwrap();
        drop(tx);
        drop(other);
        let ready = || panic!("nothing to wait for");
        assert_eq!(block_on(rx.recv(), ready), Some("last"));
        assert_eq!(block_on(rx.recv(), ready), None);
    }

    #[test]
    fn a_batch_takes_everything_queued_in_order() {
        let (tx, mut rx) = channel();
        let other = tx.clone();
        tx.send(1).unwrap();
        other.send(2).unwrap();
        tx.send(3).unwrap();
        let ready = || panic!("queued");
        assert_eq!(block_on(rx.recv_batch(), ready), Some(vec![1, 2, 3]));
    }

    #[test]
    fn a_batch_ends_after_the_queue_is_drained() {
        let (tx, mut rx) = channel();
        tx.send("last").unwrap();
        drop(tx);
        let ready = || panic!("nothing to wait for");
        assert_eq!(block_on(rx.recv_batch(), ready), Some(vec!["last"]));
        assert_eq!(block_on(rx.recv_batch(), ready), None);
    }

    #[test]
    fn the_last_sender_wakes_a_pending_receiver() {
        let (tx, mut rx) = channel::<()>();
        let other = tx.clone();
        let (waiting, is_waiting) = mpsc::channel();
        let sender = thread::spawn(move || {
            is_waiting.recv().unwrap();
            drop(tx);
            drop(other);
        });
        assert_eq!(block_on(rx.recv(), || waiting.send(()).unwrap()), None);
        sender.join().unwrap();
    }

    #[test]
    fn sending_fails_once_the_receiver_is_gone() {
        let (tx, rx) = channel();
        let item = Arc::new(());
        tx.send(item.clone()).unwrap();
        drop(rx);
        // What was queued is dropped with the receiver.
        assert_eq!(Arc::strong_count(&item), 1);
        assert_eq!(tx.send(item.clone()), Err(item));
    }
}
