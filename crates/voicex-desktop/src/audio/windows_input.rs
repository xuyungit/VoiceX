//! Session-aware WASAPI capture settings shared by desktop hosts.

#[cfg(target_os = "windows")]
pub fn windows_session_protocol() -> Option<u16> {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSClientProtocolType, WTSFreeMemory,
        WTSQuerySessionInformationW,
    };

    let mut buffer = std::ptr::null_mut();
    let mut bytes = 0;
    // WTS owns the returned USHORT buffer until WTSFreeMemory is called.
    let success = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSClientProtocolType,
            &mut buffer,
            &mut bytes,
        )
    };
    if success == 0 {
        log::warn!(
            "Failed to query Windows audio session protocol: {}",
            std::io::Error::last_os_error()
        );
        return None;
    }
    if buffer.is_null() || bytes != std::mem::size_of::<u16>() as u32 {
        if !buffer.is_null() {
            unsafe { WTSFreeMemory(buffer.cast()) };
        }
        log::warn!(
            "Invalid Windows audio session protocol response ({} bytes)",
            bytes
        );
        return None;
    }

    let protocol = unsafe { buffer.read() };
    unsafe { WTSFreeMemory(buffer.cast()) };
    Some(protocol)
}

#[cfg(any(target_os = "windows", test,feature="test-support"))]
pub fn windows_input_buffer_size(
    sample_rate: u32,
    session_protocol: Option<u16>,
) -> cpal::BufferSize {
    // WTSClientProtocolType returns 2 for RDP. The larger WASAPI buffer
    // provides capacity for redirected audio arriving in bursts.
    const RDP_PROTOCOL: u16 = 2;
    if session_protocol == Some(RDP_PROTOCOL) {
        cpal::BufferSize::Fixed(sample_rate / 2)
    } else {
        cpal::BufferSize::Default
    }
}
