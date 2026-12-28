//! Work on many sessions in parallel, with the results in order and little of it in memory.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rayon::Scope;

use super::Stopped;

/// How far ahead of the first unfinished item work goes, in items per thread.
const AHEAD: usize = 4;
/// How much of the files is worked on at once. No file counts for more than half of it, so
/// that a huge one doesn't make all others wait.
const BYTES_AT_ONCE: u64 = 256 << 20;

/// When to give up.
#[derive(Clone, Default)]
pub(crate) struct Stop {
    deadline: Option<Instant>,
    cancel: Option<Arc<AtomicBool>>,
}

impl Stop {
    pub fn new(timeout: Option<Duration>, cancel: Option<Arc<AtomicBool>>) -> Self {
        Self {
            // None for one so long that it can't be told
            deadline: timeout.and_then(|timeout| Instant::now().checked_add(timeout)),
            cancel,
        }
    }

    pub fn reason(&self) -> Option<Stopped> {
        let cancelled = |flag: &Arc<AtomicBool>| flag.load(Ordering::Relaxed);
        if self.cancel.as_ref().is_some_and(cancelled) {
            Some(Stopped::Cancelled)
        } else if self.deadline.is_some_and(|end| Instant::now() >= end) {
            Some(Stopped::Timeout)
        } else {
            None
        }
    }
}

/// Run `check` on the items in rayon's pool, and `work` on those it has no result for: only
/// they have their `size` in memory. `take` gets the results in the order of the items,
/// each as soon as those before it are there, until it returns why that is enough. So what it
/// has seen is always the start of the list, without a gap.
///
/// A slow item doesn't make the others wait, until they are too far ahead of it: finished
/// results wait in memory.
pub(crate) fn ordered<T: Sync, R: Send>(
    items: &[T],
    stop: &Stop,
    size: impl Fn(&T) -> u64 + Sync,
    check: impl Fn(&T) -> Option<R> + Sync,
    work: impl Fn(&T) -> R + Sync,
    take: impl FnMut(R) -> Option<Stopped> + Send,
) -> Option<Stopped> {
    let run = Run {
        items,
        stop,
        size: |item: &T| size(item).min(BYTES_AT_ONCE / 2),
        check,
        work,
        threads: rayon::current_num_threads(),
        state: Mutex::new(State {
            next: 0,
            done: 0,
            queued: 0,
            active: 0,
            checked: BTreeSet::new(),
            bytes: 0,
            waiting: BTreeMap::new(),
            take,
            stopped: None,
        }),
    };
    rayon::scope(|scope| run.start(scope));
    let state = run.state.into_inner();
    state.unwrap_or_else(PoisonError::into_inner).stopped
}

struct Run<'a, T, R, S, C, W, F> {
    items: &'a [T],
    stop: &'a Stop,
    size: S,
    check: C,
    work: W,
    threads: usize,
    state: Mutex<State<R, F>>,
}

struct State<R, F> {
    /// The next item to start with.
    next: usize,
    /// The first item whose result `take` hasn't got.
    done: usize,
    /// Tasks that have no item yet, and those that have one.
    queued: usize,
    active: usize,
    /// Those left to `work` on, and how much of it goes on.
    checked: BTreeSet<usize>,
    bytes: u64,
    waiting: BTreeMap<usize, R>,
    take: F,
    stopped: Option<Stopped>,
}

enum Task {
    Check(usize),
    Work(usize),
}

impl<T, R, S, C, W, F> Run<'_, T, R, S, C, W, F>
where
    T: Sync,
    R: Send,
    S: Fn(&T) -> u64 + Sync,
    C: Fn(&T) -> Option<R> + Sync,
    W: Fn(&T) -> R + Sync,
    F: FnMut(R) -> Option<Stopped> + Send,
{
    /// Give the idle threads a task.
    fn start<'s>(&'s self, scope: &Scope<'s>) {
        let tasks = {
            let mut state = self.lock();
            let idle = self.threads - state.active - state.queued;
            let end = self.items.len().min(state.done + self.threads * AHEAD);
            let left =
                (end.saturating_sub(state.next) + state.checked.len()).saturating_sub(state.queued);
            let tasks = match state.stopped {
                Some(_) => 0,
                None => idle.min(left),
            };
            state.queued += tasks;
            tasks
        };
        for _ in 0..tasks {
            scope.spawn(|scope| self.one(scope));
        }
    }

    /// Work on one item, then let others go on. Not on several in a loop: a thread that waits
    /// for a part of another item can be the one that runs this.
    fn one<'s>(&'s self, scope: &Scope<'s>) {
        // Without an item, those at work start the next tasks
        let Some(task) = self.claim() else { return };
        let (at, result) = match task {
            Task::Check(at) => (at, (self.check)(&self.items[at])),
            Task::Work(at) => (at, Some((self.work)(&self.items[at]))),
        };
        {
            let mut state = self.lock();
            let state = &mut *state;
            state.active -= 1;
            if matches!(task, Task::Work(_)) {
                state.bytes -= (self.size)(&self.items[at]);
            }
            match result {
                Some(result) => {
                    state.waiting.insert(at, result);
                }
                None => {
                    state.checked.insert(at);
                }
            }
            while let Some(result) = state.waiting.remove(&state.done) {
                state.done += 1;
                if state.stopped.is_none() {
                    state.stopped = (state.take)(result);
                }
            }
        }
        self.start(scope);
    }

    fn claim(&self) -> Option<Task> {
        let mut state = self.lock();
        state.queued -= 1;
        if state.stopped.is_none() {
            state.stopped = self.stop.reason();
        }
        if state.stopped.is_some() {
            return None;
        }
        let size = |at: &usize| (self.size)(&self.items[*at]);
        let fits = |at: &&usize| state.bytes == 0 || state.bytes + size(at) <= BYTES_AT_ONCE;
        let task = if let Some(at) = state.checked.iter().find(fits).copied() {
            state.checked.remove(&at);
            state.bytes += size(&at);
            Task::Work(at)
        } else if state.next < self.items.len().min(state.done + self.threads * AHEAD) {
            state.next += 1;
            Task::Check(state.next - 1)
        } else {
            return None;
        };
        state.active += 1;
        Some(task)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State<R, F>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    use rayon::prelude::*;

    /// Nothing is known before the work.
    fn unknown<R>(_: &u64) -> Option<R> {
        None
    }

    fn numbers(end: u64) -> Vec<u64> {
        (0..end).collect()
    }

    #[test]
    fn results_are_in_order() {
        let mut seen = Vec::new();
        let slow_start = |n: &u64| {
            std::thread::sleep(Duration::from_millis(if *n == 0 { 30 } else { n % 3 }));
            *n
        };
        let take = |n| {
            seen.push(n);
            None
        };
        // Some are too large to be worked on with another
        let size = |n: &u64| if n.is_multiple_of(7) { u64::MAX / 2 } else { 1 };
        let check = |n: &u64| n.is_multiple_of(5).then_some(*n);
        let stopped = ordered(
            &numbers(200),
            &Stop::default(),
            size,
            check,
            slow_start,
            take,
        );
        assert_eq!(stopped, None);
        assert_eq!(seen, numbers(200));
    }

    #[test]
    fn stops_early() {
        let started = AtomicUsize::new(0);
        let work = |n: &u64| {
            started.fetch_add(1, Ordering::Relaxed);
            *n
        };
        let mut seen = Vec::new();
        let take = |n| {
            seen.push(n);
            (n == 4).then_some(Stopped::Limit)
        };
        let stopped = ordered(
            &numbers(100_000),
            &Stop::default(),
            |_| 1,
            unknown,
            work,
            take,
        );
        assert_eq!(stopped, Some(Stopped::Limit));
        assert_eq!(seen, numbers(5));
        let ahead = rayon::current_num_threads() * (AHEAD + 1);
        assert!(started.into_inner() <= 5 + ahead);
    }

    #[test]
    fn gives_up() {
        let flag = Arc::new(AtomicBool::new(true));
        let stop = Stop::new(None, Some(flag));
        let stopped = ordered(&numbers(9), &stop, |_| 1, unknown, |_| (), |()| None);
        assert_eq!(stopped, Some(Stopped::Cancelled));
        let stop = Stop::new(Some(Duration::ZERO), None);
        let stopped = ordered(&numbers(9), &stop, |_| 1, unknown, |_| (), |()| None);
        assert_eq!(stopped, Some(Stopped::Timeout));
    }

    #[test]
    fn a_waiting_item_can_run_others() {
        // Work that itself waits for rayon tasks, as reading a large file does
        let work = |n: &u64| (0..500u64).into_par_iter().map(|k| k * n).sum::<u64>();
        let mut seen = 0;
        let take = |_| {
            seen += 1;
            None
        };
        ordered(&numbers(300), &Stop::default(), |_| 1, unknown, work, take);
        assert_eq!(seen, 300);
    }
}
