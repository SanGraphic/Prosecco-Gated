//! Temporarily lend the engine's expedited priority to texture workers.
use std::sync::{Mutex, MutexGuard, PoisonError};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    GetCurrentThreadId, GetThreadPriority, OpenThread, SetThreadPriority, THREAD_PRIORITY,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_LIMITED_INFORMATION,
};

use crate::engine::order::above_the_rest;

#[derive(Default)]
pub(super) struct Ranks(Mutex<State>);

#[derive(Default)]
struct State {
    threads: Vec<Worker>,
    waiting: usize,
}

struct Worker {
    handle: usize,
    original: Option<i32>,
}

impl Worker {
    fn handle(&self) -> HANDLE {
        HANDLE(self.handle as *mut _)
    }

    fn raise(&mut self) {
        let rank = above_the_rest();
        // SAFETY: the handle belongs to this worker registration.
        let previous = unsafe { GetThreadPriority(self.handle()) };
        if (-15..rank.0).contains(&previous) && unsafe { SetThreadPriority(self.handle(), rank) }.is_ok() {
            self.original = Some(previous);
        }
    }

    fn restore(&mut self) {
        if let Some(previous) = self.original.take() {
            // SAFETY: the handle belongs to this worker registration.
            let _ = unsafe { SetThreadPriority(self.handle(), THREAD_PRIORITY(previous)) };
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.restore();
        // SAFETY: OpenThread returned this owned handle.
        let _ = unsafe { CloseHandle(self.handle()) };
    }
}

impl Ranks {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn join(&self) {
        // SAFETY: query and set access to the calling thread.
        let handle = unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_LIMITED_INFORMATION, false, GetCurrentThreadId()) };
        let Ok(handle) = handle else { return };
        let mut worker = Worker { handle: handle.0 as usize, original: None };
        let mut state = self.state();
        if state.waiting > 0 {
            worker.raise();
        }
        state.threads.push(worker);
    }

    pub(super) fn lend(&self) -> Lent<'_> {
        let mut state = self.state();
        state.waiting += 1;
        if state.waiting == 1 {
            state.threads.iter_mut().for_each(Worker::raise);
        }
        Lent(self)
    }
}

pub(super) struct Lent<'a>(&'a Ranks);

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.waiting -= 1;
        if state.waiting == 0 {
            state.threads.iter_mut().for_each(Worker::restore);
        }
    }
}
