// SPDX-License-Identifier: GPL-3.0-only
//! A process-wide pool of worker threads that stay alive between calls.
//!
//! The renderers split every pass (vertex stage, raster bins, shading,
//! outlines, lines...) over all cores. Starting fresh scoped threads for each
//! pass costs a thread start per core per pass: on SexOS that is a zeroed
//! 1 MiB stack, a TLS block and a kernel task each time, which is most of a
//! viewport frame on a 16-thread laptop. [`run`] instead wakes workers that
//! were started once and wait on a condition variable, so a pass costs a wake.
//!
//! A call made while another is running (from a worker, or from two threads
//! at once) falls back to fresh scoped threads, so nesting never deadlocks.
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

/// The job pointer handed to workers. It is only dereferenced while [`run`]
/// is waiting for them, so the borrow it erases is still alive.
#[derive(Clone, Copy)]
struct Job(*const (dyn Fn() + Sync + 'static));
unsafe impl Send for Job {}

struct State {
    job: Option<Job>,
    /// Bumped once per call; workers run each epoch at most once.
    epoch: u64,
    /// Workers with an index below this take part in the current epoch.
    want: usize,
    /// Wanted workers still running the current job.
    left: usize,
    panicked: bool,
    /// Workers started so far.
    started: usize,
}

struct Shared {
    state: Mutex<State>,
    work: Condvar,
    done: Condvar,
}

static SHARED: OnceLock<Shared> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);

fn shared() -> &'static Shared {
    SHARED.get_or_init(|| Shared { state: Mutex::new(State { job: None, epoch: 0, want: 0, left: 0, panicked: false, started: 0 }), work: Condvar::new(), done: Condvar::new() })
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `seen` is the epoch when the worker was started (read under the lock that
/// started it), so a call made before it first runs is not missed.
fn worker(index: usize, sh: &'static Shared, mut seen: u64) {
    loop {
        let job = {
            let mut st = lock(&sh.state);
            while st.epoch == seen {
                st = sh.work.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            seen = st.epoch;
            if index >= st.want {
                continue;
            }
            st.job
        };
        let ok = match job {
            Some(Job(f)) => catch_unwind(AssertUnwindSafe(|| unsafe { (*f)() })).is_ok(),
            None => true,
        };
        let mut st = lock(&sh.state);
        if !ok {
            st.panicked = true;
        }
        st.left -= 1;
        if st.left == 0 {
            sh.done.notify_all();
        }
    }
}

/// Start workers until `n` exist (or a start fails). Returns how many exist.
fn ensure(sh: &'static Shared, n: usize) -> usize {
    let mut st = lock(&sh.state);
    while st.started < n {
        let (index, seen) = (st.started, st.epoch);
        let spawned = std::thread::Builder::new().name(format!("sex-3d-{index}")).spawn(move || worker(index, sh, seen));
        if spawned.is_err() {
            break;
        }
        st.started += 1;
    }
    st.started.min(n)
}

/// Run `job` on the calling thread and on `threads - 1` pool workers at once,
/// returning when every copy has returned. `job` is expected to pull its work
/// from a shared queue, so a copy that finds nothing left just returns.
pub fn run(threads: usize, job: &(dyn Fn() + Sync)) {
    if threads <= 1 {
        return job();
    }
    if BUSY.swap(true, Ordering::Acquire) {
        // Nested or concurrent call: fresh scoped threads, as before.
        std::thread::scope(|s| {
            for _ in 1..threads {
                s.spawn(job);
            }
            job();
        });
        return;
    }
    let sh = shared();
    let helpers = ensure(sh, threads - 1);
    {
        let mut st = lock(&sh.state);
        // SAFETY: the pointer is only used by workers until `left` reaches
        // zero below, while `job` is still borrowed by this call.
        let erased: *const (dyn Fn() + Sync + 'static) = unsafe { core::mem::transmute::<*const (dyn Fn() + Sync + '_), *const (dyn Fn() + Sync + 'static)>(job as *const _) };
        st.job = Some(Job(erased));
        st.epoch += 1;
        st.want = helpers;
        st.left = helpers;
        st.panicked = false;
    }
    sh.work.notify_all();
    let mine = catch_unwind(AssertUnwindSafe(job));
    let panicked = {
        let mut st = lock(&sh.state);
        while st.left > 0 {
            st = sh.done.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.job = None;
        st.panicked
    };
    BUSY.store(false, Ordering::Release);
    if let Err(e) = mine {
        resume_unwind(e);
    }
    if panicked {
        panic!("a sex-3d worker thread panicked");
    }
}

#[cfg(test)]
mod tests {
    use super::run;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn every_copy_runs_and_workers_are_reused() {
        for _ in 0..200 {
            let n = AtomicUsize::new(0);
            run(4, &|| {
                n.fetch_add(1, Ordering::Relaxed);
            });
            assert_eq!(n.load(Ordering::Relaxed), 4);
        }
    }

    #[test]
    fn nested_calls_do_not_deadlock() {
        let n = AtomicUsize::new(0);
        run(3, &|| {
            run(2, &|| {
                n.fetch_add(1, Ordering::Relaxed);
            });
        });
        assert_eq!(n.load(Ordering::Relaxed), 6);
    }
}
