//! Cooperative cancellation for long geometry engines.
//!
//! A job runs under [`scoped`] with a [`Token`] another thread may cancel. The
//! DRC, LVS and PEX engines call [`requested`] in their loops and stop with an
//! error. Before publishing results the job calls [`commit`]; whichever of
//! cancel and commit comes first wins. Threads with no token are never
//! cancelled.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const RUNNING: u8 = 0;
const CANCELLED_STATE: u8 = 1;
const COMMITTED: u8 = 2;

/// One job's cancellation state.
#[derive(Debug, Default)]
pub struct Token(AtomicU8);

impl Token {
    fn settle(&self, state: u8) -> bool {
        match self
            .0
            .compare_exchange(RUNNING, state, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => true,
            Err(current) => current == state,
        }
    }

    /// Requests a stop; `false` once the job has committed to publishing.
    pub fn cancel(&self) -> bool {
        self.settle(CANCELLED_STATE)
    }

    /// Whether the job was asked to stop.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) == CANCELLED_STATE
    }
}

thread_local! {
    static TOKEN: RefCell<Option<Arc<Token>>> = const { RefCell::new(None) };
}

/// The message of the error an engine returns when it was cancelled.
pub const CANCELLED: &str = "cancelled";

/// Runs `work` with `token` as this thread's cancellation state.
pub fn scoped<T>(token: Arc<Token>, work: impl FnOnce() -> T) -> T {
    let previous = TOKEN.replace(Some(token));
    let result = work();
    TOKEN.set(previous);
    result
}

/// Whether this thread's work was asked to stop.
pub fn requested() -> bool {
    TOKEN.with_borrow(|token| token.as_ref().is_some_and(|token| token.is_cancelled()))
}

/// Claims the right to publish; `false` if the work was cancelled first.
pub fn commit() -> bool {
    TOKEN.with_borrow(|token| token.as_ref().is_none_or(|token| token.settle(COMMITTED)))
}
