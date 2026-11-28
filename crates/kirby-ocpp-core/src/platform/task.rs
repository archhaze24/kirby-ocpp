//! Background tasks and their join handles.

#[cfg(not(target_arch = "wasm32"))]
pub use tokio::task::{JoinError, JoinHandle};

/// Spawns a task on the current Tokio runtime.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::disallowed_methods)]
#[track_caller]
pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(future)
}

#[cfg(target_arch = "wasm32")]
pub use wasm::{JoinError, JoinHandle, spawn};

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use futures_util::future::{AbortHandle, Aborted, abortable};
    use tokio::sync::oneshot;

    /// Spawns a task on the JavaScript event loop.
    pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
    where
        F: Future + 'static,
        F::Output: 'static,
    {
        let (future, abort) = abortable(future);
        let (sender, result) = oneshot::channel();
        wasm_bindgen_futures::spawn_local(async move {
            let outcome = future.await;
            let _ = sender.send(outcome);
        });
        JoinHandle { abort, result }
    }

    /// Awaits a task's result. Dropping the handle detaches the task.
    #[derive(Debug)]
    pub struct JoinHandle<T> {
        abort: AbortHandle,
        result: oneshot::Receiver<Result<T, Aborted>>,
    }

    impl<T> JoinHandle<T> {
        /// Requests cancellation of the task.
        pub fn abort(&self) {
            self.abort.abort();
        }

        /// Returns whether the task's future has completed or been dropped.
        pub fn is_finished(&self) -> bool {
            self.result.is_terminated() || !self.result.is_empty()
        }
    }

    impl<T> Future for JoinHandle<T> {
        type Output = Result<T, JoinError>;

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            Pin::new(&mut self.result).poll(cx).map(|result| {
                result
                    .map_err(JoinError::from)
                    .and_then(|outcome| outcome.map_err(JoinError::from))
            })
        }
    }

    /// An error returned when a spawned task does not yield a value.
    #[derive(Debug, thiserror::Error)]
    pub enum JoinError {
        #[error(transparent)]
        Cancelled(#[from] Aborted),
        #[error(transparent)]
        Disconnected(#[from] oneshot::error::RecvError),
    }

    impl JoinError {
        /// Returns whether the task was cancelled.
        pub fn is_cancelled(&self) -> bool {
            matches!(self, Self::Cancelled(_))
        }
    }
}
