//! Cooperative cancellation for long geometry engines.
//!
//! A job runs under [`scoped`] with a flag another thread may set. The DRC,
//! LVS and PEX engines call [`requested`] in their loops and stop with an
//! error. Threads with no flag are never cancelled.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    static FLAG: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// The message of the error an engine returns when it was cancelled.
pub const CANCELLED: &str = "cancelled";

/// Runs `work` with `flag` as this thread's cancellation request.
pub fn scoped<T>(flag: Arc<AtomicBool>, work: impl FnOnce() -> T) -> T {
    let previous = FLAG.replace(Some(flag));
    let result = work();
    FLAG.set(previous);
    result
}

/// Whether this thread's work was asked to stop.
pub fn requested() -> bool {
    FLAG.with_borrow(|flag| {
        flag.as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    })
}
