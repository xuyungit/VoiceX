//! Shared macOS Accessibility primitives. Each worker owns its handles.
//! Keep permission checks, target validation and error policy at the call sites.

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeID, CFTypeRef, TCFType};
use core_foundation::string::{CFString, CFStringRef};

pub(crate) type AXError = i32;
pub(crate) const AX_SUCCESS: AXError = 0;
pub(crate) const AX_NO_VALUE: AXError = -25212;
pub(crate) const AX_DISABLED: AXError = -25211;

#[repr(C)]
pub(crate) struct __AXUIElement {
    _private: [u8; 0],
}
pub(crate) type AXUIElementRef = *const __AXUIElement;

#[allow(non_snake_case)]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyAttributeNames(element: AXUIElementRef, names: *mut CFArrayRef) -> AXError;
    fn AXUIElementCopyParameterizedAttributeNames(
        element: AXUIElementRef,
        names: *mut CFArrayRef,
    ) -> AXError;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: AXUIElementRef,
        parameterized_attribute: CFStringRef,
        parameter: CFTypeRef,
        result: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementGetTypeID() -> CFTypeID;
}

#[allow(non_snake_case)]
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    /// True while any process has enabled secure keyboard entry (password
    /// fields, Terminal's "Secure Keyboard Entry", …).
    fn IsSecureEventInputEnabled() -> bool;
}

/// Query the current process without prompting. Do not cache permission.
pub(crate) fn is_process_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub(crate) fn secure_event_input_enabled() -> bool {
    unsafe { IsSecureEventInputEnabled() }
}

// A successful null is meaningful for some attributes (e.g. marked text).
// Adopt any returned +1 object even when the API reports an error.
pub(crate) type Attribute = Result<Option<CFType>, AXError>;

fn copy_value(copy: impl FnOnce(*mut CFTypeRef) -> AXError) -> Attribute {
    let mut raw = std::ptr::null();
    let status = copy(&mut raw);
    let value = (!raw.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(raw) });
    if status == AX_SUCCESS {
        Ok(value)
    } else {
        Err(status)
    }
}

/// An owned AXUIElement. Cloning retains the same object on this worker.
#[derive(Clone, PartialEq)]
pub(crate) struct Element(CFType);

impl Element {
    pub(crate) fn system_wide() -> Option<Self> {
        let raw = unsafe { AXUIElementCreateSystemWide() };
        (!raw.is_null()).then(|| Self(unsafe { CFType::wrap_under_create_rule(raw.cast()) }))
    }

    pub(crate) fn application(pid: i32) -> Option<Self> {
        let raw = unsafe { AXUIElementCreateApplication(pid) };
        (!raw.is_null()).then(|| Self(unsafe { CFType::wrap_under_create_rule(raw.cast()) }))
    }

    pub(crate) fn from_value(value: CFType) -> Option<Self> {
        (value.type_of() == unsafe { AXUIElementGetTypeID() }).then_some(Self(value))
    }

    pub(crate) fn as_raw(&self) -> AXUIElementRef {
        self.0.as_CFTypeRef().cast()
    }

    pub(crate) fn attribute(&self, name: &str) -> Attribute {
        let name = CFString::new(name);
        copy_value(|out| unsafe {
            AXUIElementCopyAttributeValue(self.as_raw(), name.as_concrete_TypeRef(), out)
        })
    }

    pub(crate) fn parameter_attribute(&self, name: &str, parameter: &impl TCFType) -> Attribute {
        let name = CFString::new(name);
        copy_value(|out| unsafe {
            AXUIElementCopyParameterizedAttributeValue(
                self.as_raw(),
                name.as_concrete_TypeRef(),
                parameter.as_CFTypeRef(),
                out,
            )
        })
    }

    pub(crate) fn attribute_names(&self) -> Result<Option<Vec<String>>, AXError> {
        self.names(AXUIElementCopyAttributeNames)
    }

    pub(crate) fn parameterized_attribute_names(&self) -> Result<Option<Vec<String>>, AXError> {
        self.names(AXUIElementCopyParameterizedAttributeNames)
    }

    fn names(
        &self,
        copy: unsafe extern "C" fn(AXUIElementRef, *mut CFArrayRef) -> AXError,
    ) -> Result<Option<Vec<String>>, AXError> {
        let mut raw = std::ptr::null();
        let status = unsafe { copy(self.as_raw(), &mut raw) };
        let names =
            (!raw.is_null()).then(|| unsafe { CFArray::<CFString>::wrap_under_create_rule(raw) });
        if status != AX_SUCCESS {
            return Err(status);
        }
        Ok(names.map(|array| array.iter().map(|name| name.to_string()).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_preserves_null_success_and_releases_outputs_on_error() {
        assert!(matches!(copy_value(|_| AX_SUCCESS), Ok(None)));
        let value = CFString::new("owned output from a simulated failed AX read");
        let initial = value.retain_count();
        let read = |status| {
            copy_value(|out| {
                unsafe { *out = core_foundation::base::CFRetain(value.as_CFTypeRef()) };
                status
            })
        };
        for error in [AX_DISABLED, AX_NO_VALUE, -25204] {
            assert!(matches!(read(error), Err(code) if code == error));
            assert_eq!(value.retain_count(), initial);
        }
        let result = read(AX_SUCCESS).unwrap().unwrap();
        assert_eq!(value.retain_count(), initial + 1);
        assert!(Element::from_value(result).is_none());
        assert_eq!(value.retain_count(), initial);
    }

    #[test]
    fn only_real_elements_can_be_adopted_as_ax_handles() {
        let element = Element::application(std::process::id() as i32).unwrap();
        let copy = Element::from_value(element.0.clone()).unwrap();
        drop(element);
        assert!(!copy.as_raw().is_null());
        assert!(Element::from_value(CFString::new("not an element").into_CFType()).is_none());
    }
}
