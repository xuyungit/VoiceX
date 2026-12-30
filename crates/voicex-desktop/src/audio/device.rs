//! Audio input device manager
//!
//! Enumerates and manages audio input devices.

use cpal::Device;
use cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum AudioCaptureError {
    #[error("Audio capture is already running")]
    AlreadyRunning,

    #[error("Audio capture is not running")]
    NotRunning,

    #[error("No input device available")]
    NoDevice,

    #[error("Selected microphone unavailable and no system default input")]
    NoDefaultInput,

    #[error("{0} ({:?}): {1}", .1.kind())]
    Input(&'static str, #[source] cpal::Error),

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

pub fn selected_uid(uid: Option<&str>) -> Option<&str> {
    uid.filter(|uid| *uid != SYSTEM_DEFAULT_UID)
}

pub fn device_name(device: &Device) -> Option<String> {
    device
        .description()
        .ok()
        .map(|description| description.name().to_owned())
}

pub struct ResolvedInput<T = Device> {
    pub device: T,
    pub fallback_to_default: bool,
}

// Only a missing selection can redirect capture. Once we find the device,
// errors opening it belong to that device and must reach the caller.
fn resolve_named<T>(
    devices: impl Iterator<Item = T>,
    mut matches: impl FnMut(&T) -> Result<bool, cpal::Error>,
    default: impl FnOnce() -> Option<T>,
) -> Result<ResolvedInput<T>, AudioCaptureError> {
    let mut unreadable = None;
    for device in devices {
        match matches(&device) {
            Ok(true) => {
                return Ok(ResolvedInput {
                    device,
                    fallback_to_default: false,
                });
            }
            Ok(false) => (),
            Err(error) => unreadable = Some(error),
        }
    }
    // A failed lookup isn't evidence of disconnection. A later positive
    // match above still wins if an unrelated endpoint was unreadable.
    if let Some(error) = unreadable {
        return Err(AudioCaptureError::Input("description", error));
    }
    Ok(ResolvedInput {
        device: default().ok_or(AudioCaptureError::NoDefaultInput)?,
        fallback_to_default: true,
    })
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

    /// Resolve on each open so reconnecting restores the saved preference.
    pub fn resolve_device(preferred_uid: Option<&str>) -> Result<ResolvedInput, AudioCaptureError> {
        let host = cpal::default_host();
        let devices = || {
            host.input_devices()
                .map_err(|e| AudioCaptureError::Input("enumerate", e))
        };
        if let Some(uid) = selected_uid(preferred_uid) {
            return resolve_named(
                devices()?,
                |device| {
                    device
                        .description()
                        .map(|description| description.name() == uid)
                },
                || host.default_input_device(),
            );
        }

        // Keep the existing follow-system policy for hosts without a default.
        let device = match host.default_input_device() {
            Some(device) => device,
            None => {
                let last = devices()?.last();
                host.default_input_device()
                    .or(last)
                    .ok_or(AudioCaptureError::NoDevice)?
            }
        };
        Ok(ResolvedInput {
            device,
            fallback_to_default: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unplug_uses_only_the_system_default_and_reconnect_restores_the_preference() {
        let saved = "wireless";
        let selected = |name: &&str| Ok(*name == saved);
        let missing = ["webcam", "internal"];
        let input = resolve_named(missing.into_iter(), selected, || Some("internal")).unwrap();
        assert!(input.fallback_to_default);
        assert_eq!(input.device, "internal");
        assert!(matches!(
            resolve_named(missing.into_iter(), selected, || None),
            Err(AudioCaptureError::NoDefaultInput)
        ));
        let input = resolve_named(["internal", saved].into_iter(), selected, || {
            panic!("a connected microphone must not query the default")
        })
        .unwrap();
        assert!(!input.fallback_to_default);
        assert_eq!(input.device, saved);
    }

    #[test]
    fn unreadable_device_is_not_evidence_of_disconnection() {
        let matching = |id: &u8| match id {
            1 => Err(cpal::Error::with_message(
                cpal::ErrorKind::PermissionDenied,
                "denied",
            )),
            _ => Ok(*id == 2),
        };
        let default = || panic!("unexpected fallback");
        assert!(matches!(
            resolve_named([1].into_iter(), matching, default),
            Err(AudioCaptureError::Input("description", _))
        ));
        assert_eq!(
            resolve_named([1, 2].into_iter(), matching, default)
                .unwrap()
                .device,
            2
        );
    }
}
