//! `SMAppService.mainApp` and the login-launch Apple event.

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::NSError;

use super::AutostartState;

#[link(name = "ServiceManagement", kind = "framework")]
extern "C" {}

// SMAppServiceStatus
const STATUS_NOT_REGISTERED: isize = 0;
const STATUS_ENABLED: isize = 1;
const STATUS_REQUIRES_APPROVAL: isize = 2;
const STATUS_NOT_FOUND: isize = 3;

const fn four_cc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const K_AE_OPEN_APPLICATION: u32 = four_cc(b"oapp");
const KEY_AE_PROP_DATA: u32 = four_cc(b"prdt");
const KEY_AE_LAUNCHED_AS_LOG_IN_ITEM: u32 = four_cc(b"lgit");

/// `None` before macOS 13, where the class does not exist.
fn main_app_service() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"SMAppService")?;
    Some(unsafe { msg_send![class, mainAppService] })
}

pub fn status() -> Result<AutostartState, String> {
    let Some(service) = main_app_service() else {
        return Ok(AutostartState::Unsupported);
    };
    let status: isize = unsafe { msg_send![&*service, status] };
    Ok(match status {
        STATUS_ENABLED => AutostartState::Enabled,
        STATUS_REQUIRES_APPROVAL => AutostartState::RequiresApproval,
        STATUS_NOT_REGISTERED | STATUS_NOT_FOUND => AutostartState::Disabled,
        other => return Err(format!("Unknown SMAppService status {other}")),
    })
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let service =
        main_app_service().ok_or_else(|| "Launch at login needs macOS 13 or later".to_string())?;
    let result: Result<(), Retained<NSError>> = unsafe {
        if enabled {
            msg_send![&*service, registerAndReturnError: _]
        } else {
            msg_send![&*service, unregisterAndReturnError: _]
        }
    };
    result.map_err(|err| {
        let action = if enabled { "register" } else { "unregister" };
        format!(
            "SMAppService {action} failed: {} ({} {})",
            err.localizedDescription(),
            err.domain(),
            err.code()
        )
    })?;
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

/// loginwindow opens login items with `keyAEPropData = keyAELaunchedAsLogInItem`
/// on the open-application event.
pub fn launched_at_login() -> bool {
    let Some(manager_class) = AnyClass::get(c"NSAppleEventManager") else {
        return false;
    };
    unsafe {
        let manager: Retained<AnyObject> = msg_send![manager_class, sharedAppleEventManager];
        let event: Option<Retained<AnyObject>> = msg_send![&*manager, currentAppleEvent];
        let Some(event) = event else {
            return false;
        };
        let event_id: u32 = msg_send![&*event, eventID];
        if event_id != K_AE_OPEN_APPLICATION {
            return false;
        }
        let property: Option<Retained<AnyObject>> =
            msg_send![&*event, paramDescriptorForKeyword: KEY_AE_PROP_DATA];
        let Some(property) = property else {
            return false;
        };
        let code: u32 = msg_send![&*property, enumCodeValue];
        code == KEY_AE_LAUNCHED_AS_LOG_IN_ITEM
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_management_is_linked_and_status_is_readable() {
        // Any macOS this is built on is 13+, so the class must resolve; a
        // missing class would mean the framework did not link.
        assert!(main_app_service().is_some());
        assert!(status().is_ok());
    }

    #[test]
    fn a_test_process_is_not_a_login_launch() {
        assert!(!launched_at_login());
    }
}
