//! The per-user Run entry and its Startup apps switch.

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};

use super::{AUTOSTART_ARG, AutostartState};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Written by Task Manager / Settings → Startup apps. The value is 12 bytes;
/// an odd first byte (0x03, 0x01) means switched off, even (0x02, 0x06) on.
const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn registry_error(action: &str, status: WIN32_ERROR) -> String {
    format!("Failed to {action} (Win32 error {status})")
}

fn expected_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Failed to locate VoiceX.exe: {e}"))?;
    Ok(format!("\"{}\" {AUTOSTART_ARG}", exe.display()))
}

/// Run entries are short command lines; 32 KiB covers MAX_PATH many times.
fn read_value(name: &str, subkey: &str, flags: u32) -> Result<Option<Vec<u8>>, String> {
    let subkey = wide(subkey);
    let name = wide(name);
    let mut buffer = vec![0u8; 32 * 1024];
    let mut size = buffer.len() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    match status {
        ERROR_SUCCESS => {
            buffer.truncate(size as usize);
            Ok(Some(buffer))
        }
        ERROR_FILE_NOT_FOUND => Ok(None),
        other => Err(registry_error("read the startup entry", other)),
    }
}

fn read_run_command(name: &str) -> Result<Option<String>, String> {
    Ok(read_value(name, RUN_KEY, RRF_RT_REG_SZ)?.map(|bytes| {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&unit| unit != 0)
            .collect();
        String::from_utf16_lossy(&units)
    }))
}

fn switched_off_in_startup_apps(name: &str) -> Result<bool, String> {
    Ok(read_value(name, APPROVED_KEY, RRF_RT_REG_BINARY)?
        .and_then(|bytes| bytes.first().copied())
        .is_some_and(|flag| flag & 1 == 1))
}

fn write_run_command(name: &str, command: &str) -> Result<(), String> {
    let subkey = wide(RUN_KEY);
    let name = wide(name);
    let data = wide(command);
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(registry_error("write the startup entry", status))
    }
}

fn delete_value(name: &str, subkey: &str) -> Result<(), String> {
    let subkey = wide(subkey);
    let name = wide(name);
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey.as_ptr(), name.as_ptr()) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        other => Err(registry_error("remove the startup entry", other)),
    }
}

pub fn status(name: &str) -> Result<AutostartState, String> {
    if read_run_command(name)?.is_none() {
        return Ok(AutostartState::Disabled);
    }
    Ok(if switched_off_in_startup_apps(name)? {
        AutostartState::DisabledInSystem
    } else {
        AutostartState::Enabled
    })
}

/// Turning it on from VoiceX is the user's explicit choice, so it also clears
/// an earlier "off" in Startup apps; Windows then treats the entry as new.
pub fn set_enabled(name: &str, enabled: bool) -> Result<(), String> {
    if enabled {
        write_run_command(name, &expected_command()?)?;
    } else {
        delete_value(name, RUN_KEY)?;
    }
    delete_value(name, APPROVED_KEY)?;
    log::info!(
        "Launch at login {}",
        if enabled {
            "registered"
        } else {
            "unregistered"
        }
    );
    Ok(())
}

/// Rewrite an existing entry that points at another copy of VoiceX. The
/// Startup apps switch is left as the user set it.
pub fn repair(name: &str) -> Result<(), String> {
    let Some(current) = read_run_command(name)? else {
        return Ok(());
    };
    let expected = expected_command()?;
    if current == expected {
        return Ok(());
    }
    log::info!("Launch-at-login entry pointed at {current}; updating to {expected}");
    write_run_command(name, &expected)
}
