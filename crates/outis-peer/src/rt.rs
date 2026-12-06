//! What the engine needs from a runtime, on a machine (Tokio) and in a
//! browser (the page's event loop and timers).

use std::future::Future;

use futures::future::{AbortHandle, Abortable};

#[cfg(not(target_arch = "wasm32"))]
pub use tokio::time::{Instant, interval_at, sleep_until};
#[cfg(target_arch = "wasm32")]
pub use wasmtimer::std::Instant;
#[cfg(target_arch = "wasm32")]
pub use wasmtimer::tokio::{interval_at, sleep_until};

/// Runs `task` in the background until it ends or the handle aborts it.
#[cfg(not(target_arch = "wasm32"))]
pub fn spawn(task: impl Future<Output = ()> + Send + 'static) -> AbortHandle {
    let (handle, registration) = AbortHandle::new_pair();
    tokio::spawn(async move {
        let _ = Abortable::new(task, registration).await;
    });
    handle
}

/// Runs `task` on the page's event loop until it ends or the handle aborts
/// it. A page has one thread, so nothing needs to be `Send`.
#[cfg(target_arch = "wasm32")]
pub fn spawn(task: impl Future<Output = ()> + 'static) -> AbortHandle {
    let (handle, registration) = AbortHandle::new_pair();
    wasm_bindgen_futures::spawn_local(async move {
        let _ = Abortable::new(task, registration).await;
    });
    handle
}
