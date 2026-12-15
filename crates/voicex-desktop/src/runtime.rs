use std::{
    future::Future,
    sync::{LazyLock, OnceLock},
};
use tokio::runtime::{Handle, Runtime};

static HOST: OnceLock<Handle> = OnceLock::new();
/// Hosts with a running executor install its handle before creating speech services.
pub fn use_host(handle: Handle) {
    HOST.set(handle)
        .expect("Desktop runtime already initialized");
}
fn handle() -> &'static Handle {
    HOST.get_or_init(|| RUNTIME.handle().clone())
}

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("VoiceX network runtime")
});

pub fn spawn(task: impl Future<Output = ()> + Send + 'static) {
    handle().spawn(task);
}
pub fn spawn_blocking(task: impl FnOnce() + Send + 'static) {
    handle().spawn_blocking(task);
}
pub fn block_on<F: Future>(task: F) -> F::Output {
    handle().block_on(task)
}

pub async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| e.to_string())?
}
