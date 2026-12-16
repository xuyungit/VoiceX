/// Derive a stable, privacy-preserving SHA-256 machine fingerprint (cross-platform).
pub fn current_machine_fingerprint() -> String {
    use sha2::{Digest, Sha256};

    let raw_id = read_os_machine_id().unwrap_or_else(|| {
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "unknown-host".to_string());
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        format!("{host}:{user}")
    });
    let mut hasher = Sha256::new();
    hasher.update(b"voicex-install-fp-v1:");
    hasher.update(std::env::consts::OS.as_bytes());
    hasher.update(b":");
    hasher.update(std::env::consts::ARCH.as_bytes());
    hasher.update(b":");
    hasher.update(raw_id.trim().as_bytes());
    hex::encode(hasher.finalize())
}

fn read_os_machine_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        use core_foundation::base::{CFAllocatorRef, CFType, CFTypeRef, TCFType};
        use core_foundation::string::{CFString, CFStringRef};
        use std::ffi::{c_char, c_void};

        #[link(name = "IOKit", kind = "framework")]
        unsafe extern "C" {
            fn IOServiceMatching(name: *const c_char) -> *mut c_void;
            fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
            fn IORegistryEntryCreateCFProperty(
                entry: u32,
                key: CFStringRef,
                allocator: CFAllocatorRef,
                options: u32,
            ) -> CFTypeRef;
            fn IOObjectRelease(object: u32) -> i32;
        }

        // SAFETY: IOServiceMatching's reference is consumed by IOServiceGetMatchingService,
        // `service` is released unconditionally when non-zero, and the returned CFProperty
        // follows the Core Foundation Create Rule and is owned by `CFType`.
        unsafe {
            let matching = IOServiceMatching(c"IOPlatformExpertDevice".as_ptr());
            if matching.is_null() {
                return None;
            }
            // 0 == kIOMainPortDefault / kIOMasterPortDefault.
            let service = IOServiceGetMatchingService(0, matching);
            if service == 0 {
                return None;
            }
            let key = CFString::new("IOPlatformUUID");
            let prop = IORegistryEntryCreateCFProperty(
                service,
                key.as_concrete_TypeRef(),
                std::ptr::null(),
                0,
            );
            IOObjectRelease(service);
            if prop.is_null() {
                return None;
            }
            let value = CFType::wrap_under_create_rule(prop).downcast::<CFString>()?;
            let uuid = value.to_string();
            let trimmed = uuid.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
    }
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
        };

        let subkey: Vec<u16> = r"SOFTWARE\Microsoft\Cryptography"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let value: Vec<u16> = "MachineGuid"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut buffer = [0u16; 128];
        let mut size = std::mem::size_of_val(&buffer) as u32;
        // SAFETY: `subkey` and `value` are NUL-terminated UTF-16 strings and
        // `buffer`/`size` describe a valid writable output buffer.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != ERROR_SUCCESS {
            log::warn!(
                "Failed to read Windows MachineGuid registry value (status {})",
                status
            );
            return None;
        }
        let units = &buffer[..(size as usize / 2).min(buffer.len())];
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let guid = String::from_utf16_lossy(&units[..end]);
        let trimmed = guid.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::fs::read_to_string("/etc/machine-id")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}
