use voicex_desktop::input_host::MainThread;

pub fn main_thread(_app: &tauri::AppHandle) -> MainThread {
    #[cfg(target_os = "macos")]
    {
        let app = _app.clone();
        MainThread::Host(std::sync::Arc::new(move |task| {
            app.run_on_main_thread(task).map_err(|e| e.to_string())
        }))
    }
    #[cfg(not(target_os = "macos"))]
    MainThread::Native
}
