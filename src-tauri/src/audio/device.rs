//! Audio input device manager
//!
//! Enumerates and manages audio input devices.

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::Device;
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum AudioCaptureError {
    #[error("Audio capture is already running")]
    AlreadyRunning,

    #[error("Audio capture is not running")]
    NotRunning,

    #[error("No input device available")]
    NoDevice,

    #[error("Audio capture cancelled before start completed")]
    Cancelled,

    #[error("Failed to start capture: {0}")]
    StartFailed(String),

    #[error("Failed to stop capture: {0}")]
    StopFailed(String),
}

/// Represents an audio input device
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDevice {
    pub uid: String,
    pub name: String,
    pub is_default: bool,
}

/// Special UID representing "follow system default"
pub const SYSTEM_DEFAULT_UID: &str = "__system_default__";

pub(super) fn device_name(device: &Device) -> Option<String> {
    device
        .description()
        .ok()
        .map(|description| description.name().to_owned())
}

/// Manages audio input devices
pub struct AudioInputDeviceManager;

impl AudioInputDeviceManager {
    /// Get list of available input devices, with "System Default" as first option
    pub fn get_devices() -> Vec<AudioDevice> {
        let host = cpal::default_host();
        let default_name = host.default_input_device().as_ref().and_then(device_name);

        let mut result = vec![AudioDevice {
            uid: SYSTEM_DEFAULT_UID.to_string(),
            name: "System Default".to_string(),
            is_default: true, // System Default is always marked as "default" option
        }];

        match host.input_devices() {
            Ok(devices) => {
                result.extend(devices.filter_map(|device| {
                    let name = device_name(&device)?;
                    let is_current_default =
                        default_name.as_ref().map(|n| n == &name).unwrap_or(false);

                    Some(AudioDevice {
                        uid: name.clone(),
                        name: if is_current_default {
                            format!("{} (Current Default)", name)
                        } else {
                            name
                        },
                        is_default: false, // Only the virtual "System Default" is marked as default
                    })
                }));
            }
            Err(err) => {
                log::warn!("Failed to enumerate input devices: {}", err);
            }
        }

        result
    }

    /// Whether the host has any input device at all. On macOS the default
    /// input is reported even when nothing can record (the unknown object),
    /// so only the enumeration can tell a missing microphone apart. An
    /// enumeration error counts as "has devices": it does not prove absence.
    pub fn has_input_devices() -> bool {
        match cpal::default_host().input_devices() {
            Ok(mut devices) => devices.next().is_some(),
            Err(err) => {
                log::warn!("Failed to enumerate input devices: {}", err);
                true
            }
        }
    }

    /// Resolve an input device by UID (or default if missing/system default selected)
    pub fn resolve_device(preferred_uid: Option<&str>) -> Result<Device, AudioCaptureError> {
        let host = cpal::default_host();

        // If no preference or explicitly "System Default", use the system default device
        if preferred_uid.is_none() || preferred_uid == Some(SYSTEM_DEFAULT_UID) {
            if let Some(default) = host.default_input_device() {
                return Ok(default);
            }
            // Fall through to try any available device
        }

        let mut devices = host
            .input_devices()
            .map_err(|e| AudioCaptureError::StartFailed(format!("Failed to list devices: {}", e)))?
            .collect::<Vec<_>>();

        if let Some(uid) = preferred_uid {
            if uid != SYSTEM_DEFAULT_UID {
                if let Some(device) = devices.iter().find_map(|device| {
                    let name = device_name(device)?;
                    if name == uid {
                        Some(device.clone())
                    } else {
                        None
                    }
                }) {
                    return Ok(device);
                }
                log::warn!(
                    "Preferred device UID {} not found, falling back to default",
                    uid
                );
            }
        }

        // Final fallback: system default or any available device
        if let Some(default) = host.default_input_device() {
            return Ok(default);
        }

        devices.pop().ok_or(AudioCaptureError::NoDevice)
    }
}
