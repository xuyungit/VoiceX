mod common;
mod display;
#[cfg(feature = "unstable_grab")]
mod grab;
mod keyboard;
mod keycodes;
mod listen;
mod simulate;

pub use crate::macos::display::display_size;
#[cfg(feature = "unstable_grab")]
pub use crate::macos::grab::{grab, grab_with_ready, grab_with_tap_status};
pub use crate::macos::keyboard::Keyboard;
pub use crate::macos::keycodes::{
    code_from_key as macos_virtual_keycode, key_from_code as macos_key_from_code,
};
pub use crate::macos::listen::listen;
pub use crate::macos::simulate::simulate;
