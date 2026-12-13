#[derive(Clone)]
pub(crate) struct AppHandle;

#[cfg(target_os = "macos")]
impl AppHandle {
    pub(crate) fn run_on_main_thread(
        &self,
        task: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        dispatch2::DispatchQueue::main().exec_async(task);
        Ok(())
    }
}
