# Vendored Dependencies

This directory contains the patched Cargo dependency and bundled native runtime files.

## rdev

Upstream rdev (0.5) uses `static mut` for global event callbacks, which is unsound in multi-threaded async contexts like Tauri's tokio runtime. Key modifications:

- **Thread-safe callbacks**: `GLOBAL_CALLBACK` wrapped in `lazy_static! + Mutex<Option<…>>` on both macOS and Windows.
- **`Send` bounds**: Added to `listen()` / `grab()` callback closures so they can be safely moved across threads.
- **Windows raw pointer fix**: Switched to `&raw mut` syntax for hook callback dereferencing.
- **macOS event tap**: Use objc2 autorelease pools and opaque C pointers for the run loop, removing the legacy cocoa and block dependencies.
- **macOS keyboard state**: Removed shared `KEYBOARD_STATE` lazy_static to eliminate lock contention during event processing.

These changes are necessary for safe global hotkey capture in an async desktop application.
