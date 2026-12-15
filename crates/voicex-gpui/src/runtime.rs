use std::{future::Future, sync::LazyLock};
use tokio::runtime::Runtime;
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("VoiceX network runtime")
});

pub fn spawn(task: impl Future<Output = ()> + Send + 'static) {
    RUNTIME.spawn(task);
}
pub fn spawn_blocking(task: impl FnOnce() + Send + 'static) {
    RUNTIME.spawn_blocking(task);
}
pub fn block_on<F: Future>(task: F) -> F::Output {
    RUNTIME.block_on(task)
}

pub async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| e.to_string())?
}
