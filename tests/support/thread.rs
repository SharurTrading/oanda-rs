//! Tests of code that must not block its thread.
use std::time::Duration;

/// Run a test on its own thread, so that a call blocking its thread fails this test by name.
/// A Tokio timeout could not fire there.
pub fn unblocked<F: Future<Output = ()>>(test: impl FnOnce() -> F + Send + 'static) {
    let (finished, wait) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(test());
        finished.send(()).expect("test waits");
    });
    assert_ne!(
        wait.recv_timeout(Duration::from_secs(20)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout),
        "capture blocked the call's thread"
    );
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}
