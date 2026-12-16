//! Selection-specific Accessibility policy. Calls run on the selection worker.

use core_foundation::base::{CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::{CFString, CFStringRef};

use crate::mac_ax::{
    AX_DISABLED, AX_NO_VALUE, AX_SUCCESS, AXError, AXUIElementRef, Attribute, Element as AxElement,
};
use crate::selection::SelectionError;

#[cfg(test)]
const K_AX_ERROR_ATTRIBUTE_UNSUPPORTED: AXError = -25205;
#[cfg(test)]
const K_AX_ERROR_NOT_IMPLEMENTED: AXError = -25208;
/// The attribute answered with something other than a string.
const WRONG_TYPE_STATUS: AXError = 1;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
}

/// Applications known to need [`enable_manual_accessibility`], by bundle id.
///
/// An allow-list, not a rule for Electron as a class: Chrome serves
/// `AXSelectedText` with no intervention at all, and so does at least one other
/// Electron app measured in plan §5.4. Writing the attribute changes the target
/// application's state, so it is done only where it has been shown to be both
/// necessary and sufficient.
const MANUAL_ACCESSIBILITY_APPS: [&str; 2] = ["com.microsoft.VSCode", "com.vscodium.codium"];

pub fn needs_manual_accessibility(bundle_id: Option<&str>) -> bool {
    bundle_id.is_some_and(|id| MANUAL_ACCESSIBILITY_APPS.contains(&id))
}

/// Ask an Electron application to build its accessibility tree.
///
/// Electron exposes nothing to the Accessibility API until `AXManualAccessibility`
/// is set, which is why a cold VS Code answers `AXFocusedUIElement` with nothing
/// and the read falls through to the clipboard. Avoiding that fallback is worth
/// something on its own: it is the only path that touches what the user copied.
///
/// Returns whether the attribute was accepted. Deliberately noisy in the log —
/// this modifies another application's state, and a change we made should never
/// have to be inferred later.
pub fn enable_manual_accessibility(pid: i32) -> Result<bool, SelectionError> {
    let Some(app) = AxElement::application(pid) else {
        return Ok(false);
    };

    let attribute = CFString::new("AXManualAccessibility");
    let value = CFBoolean::true_value();
    let status = unsafe {
        AXUIElementSetAttributeValue(
            app.as_raw(),
            attribute.as_concrete_TypeRef(),
            value.as_CFTypeRef(),
        )
    };

    if status == AX_SUCCESS {
        log::info!("Enabled AXManualAccessibility on pid {pid}");
        Ok(true)
    } else if status == AX_DISABLED {
        Err(SelectionError::PermissionDenied)
    } else {
        // Not an error worth failing the read over: the clipboard fallback
        // still works, which is exactly where we were headed anyway.
        log::debug!("AXManualAccessibility refused by pid {pid}: status {status}");
        Ok(false)
    }
}

/// What an attribute read produced. `Unsupported` and `Empty` are deliberately
/// distinct: the former means "ask the next layer", the latter means "this
/// control is authoritative and nothing is selected".
///
/// Each variant carries the raw `AXError` it came from. Several distinct codes
/// collapse into `Unsupported`, and telling them apart is the whole point of
/// the diagnostic: "this role has no such attribute" and "the element went
/// stale mid-read" both fall back to Copy, but only the first one means the
/// Accessibility path is genuinely a dead end for that application.
pub enum AttributeRead {
    Text(String),
    Empty(AXError),
    Unsupported(AXError),
    ApiDisabled,
}

impl AttributeRead {
    /// Stable token for the structured log. Part of the harness contract.
    pub fn kind(&self) -> &'static str {
        match self {
            AttributeRead::Text(_) => "text",
            AttributeRead::Empty(_) => "empty",
            AttributeRead::Unsupported(_) => "unsupported",
            AttributeRead::ApiDisabled => "api_disabled",
        }
    }

    pub fn status(&self) -> AXError {
        match self {
            AttributeRead::Text(_) => AX_SUCCESS,
            AttributeRead::Empty(status) | AttributeRead::Unsupported(status) => *status,
            AttributeRead::ApiDisabled => AX_DISABLED,
        }
    }
}

/// Which selection-related attributes the focused element advertises.
///
/// Answers, in one AX round-trip, the question phase 1 turns on: whether the
/// range-reading layer has anything to read. An element that does not list
/// `AXSelectedTextRange` cannot serve it, and a WebKit web area that lists
/// `AXSelectedTextMarkerRange` instead needs the marker API rather than the
/// standard one (plan §5).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SelectionAttributes {
    /// None when the element refused to enumerate its attributes at all.
    pub enumerated: bool,
    pub selected_text: bool,
    pub selected_text_range: bool,
    pub selected_text_marker_range: bool,
    pub value: bool,
}

impl SelectionAttributes {
    fn from_names(names: &[String]) -> Self {
        let has = |needle: &str| names.iter().any(|name| name == needle);
        Self {
            enumerated: true,
            selected_text: has("AXSelectedText"),
            selected_text_range: has("AXSelectedTextRange"),
            selected_text_marker_range: has("AXSelectedTextMarkerRange"),
            value: has("AXValue"),
        }
    }
}

pub struct FocusedElement {
    element: AxElement,
    role: Option<String>,
    subrole: Option<String>,
}

impl FocusedElement {
    /// A missing focus allows the next layer. Revoked permission must stop
    /// the entire attempt, including a retry after enabling Electron's tree.
    pub fn read() -> Result<Option<Self>, SelectionError> {
        let Some(system) = AxElement::system_wide() else {
            return Ok(None);
        };
        Self::from_focus(system.attribute("AXFocusedUIElement"))
    }

    fn from_focus(result: Attribute) -> Result<Option<Self>, SelectionError> {
        let Some(element) = optional(result)?.and_then(AxElement::from_value) else {
            return Ok(None);
        };
        Ok(Some(Self {
            role: copy_string_attribute(&element, "AXRole")?,
            subrole: copy_string_attribute(&element, "AXSubrole")?,
            element,
        }))
    }

    /// The focused element of one application, asked through its application
    /// element instead of the system-wide one.
    ///
    /// Test-only: the system-wide query needs a window-server session, which a
    /// test binary launched from a shell does not always have
    /// (`kAXErrorCannotComplete`), while the per-application query works from
    /// anywhere the process is trusted. The app itself keeps the system-wide
    /// read, which is what defines "the focused control" for a hotkey.
    #[cfg(test)]
    fn read_in_application(pid: i32) -> Option<Self> {
        let app = AxElement::application(pid)?;
        let result = app.attribute("AXFocusedUIElement");
        println!(
            "application AXFocusedUIElement status={}",
            result.as_ref().err().copied().unwrap_or(AX_SUCCESS)
        );
        Self::from_focus(result).ok().flatten()
    }

    pub fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }

    pub fn subrole(&self) -> Option<&str> {
        self.subrole.as_deref()
    }

    pub fn selected_text(&self) -> AttributeRead {
        read_string_attribute(&self.element, "AXSelectedText")
    }

    /// Read the selection the WebKit way: `AXSelectedTextMarkerRange`, then
    /// the parameterized `AXStringForTextMarkerRange` to turn the opaque range
    /// into text.
    ///
    /// A web area answers `AXSelectedText` with `kAXErrorNoValue` whether or
    /// not anything is selected, so for WebKit content this is the only
    /// Accessibility read that says anything (plan §5.1). Only meaningful on an
    /// element whose attribute list includes the marker range; the caller
    /// checks [`SelectionAttributes::selected_text_marker_range`] first rather
    /// than paying for a round trip that every non-WebKit control refuses.
    ///
    /// The marker range is an opaque `AXTextMarkerRange` that only the owning
    /// process can interpret, so it is handed straight back without being
    /// looked at. Both steps report through [`AttributeRead`]: a missing range
    /// is `Empty` (nothing selected — WebKit answers `kAXErrorNoValue` for a
    /// collapsed selection), and a refusal at either step is `Unsupported` with
    /// the raw status.
    pub fn selected_text_via_marker_range(&self) -> AttributeRead {
        let range = match self.element.attribute("AXSelectedTextMarkerRange") {
            Ok(Some(range)) => range,
            other => return string_result(other),
        };
        string_result(
            self.element
                .parameter_attribute("AXStringForTextMarkerRange", &range),
        )
    }

    /// Enumerate the element's attributes and report the selection-related ones.
    ///
    /// A missing list skips the marker probe. An explicit permission denial
    /// must not turn into a copy attempt.
    pub fn selection_attributes(&self) -> Result<SelectionAttributes, SelectionError> {
        let Some(names) = optional(self.element.attribute_names())? else {
            return Ok(SelectionAttributes::default());
        };
        log::debug!(
            "Focused element role={:?} advertises attributes: {}",
            self.role,
            names.join(",")
        );
        Ok(SelectionAttributes::from_names(&names))
    }
}

fn optional<T>(result: Result<Option<T>, AXError>) -> Result<Option<T>, SelectionError> {
    match result {
        Err(AX_DISABLED) => Err(SelectionError::PermissionDenied),
        Err(_) => Ok(None),
        Ok(value) => Ok(value),
    }
}

fn copy_string_attribute(
    element: &AxElement,
    attribute: &str,
) -> Result<Option<String>, SelectionError> {
    match read_string_attribute(element, attribute) {
        AttributeRead::Text(text) => Ok(Some(text)),
        AttributeRead::ApiDisabled => Err(SelectionError::PermissionDenied),
        AttributeRead::Empty(_) | AttributeRead::Unsupported(_) => Ok(None),
    }
}

fn read_string_attribute(element: &AxElement, attribute: &str) -> AttributeRead {
    string_result(element.attribute(attribute))
}

fn string_result(result: Attribute) -> AttributeRead {
    let value = match result {
        Err(AX_DISABLED) => return AttributeRead::ApiDisabled,
        Err(AX_NO_VALUE) => return AttributeRead::Empty(AX_NO_VALUE),
        Err(code) => return AttributeRead::Unsupported(code),
        Ok(None) => return AttributeRead::Unsupported(AX_SUCCESS),
        Ok(Some(value)) => value,
    };
    let Some(string) = value.downcast_into::<CFString>() else {
        return AttributeRead::Unsupported(WRONG_TYPE_STATUS);
    };
    let text = string.to_string();
    if text.is_empty() {
        AttributeRead::Empty(AX_SUCCESS)
    } else {
        AttributeRead::Text(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live read of whatever is frontmost, through the same layers the app uses.
    ///
    /// Ignored because it needs a frontmost application with a selection and
    /// the Accessibility permission for the test binary. Driven by
    /// `scripts/tts/marker_range_probe.sh`, which stages a Safari fixture and
    /// runs `cargo test -- --ignored live_marker_range_read --nocapture`.
    #[test]
    #[ignore]
    fn live_marker_range_read() {
        // Raw status first: `read()` folds every failure but API-disabled into
        // `None`, and "not trusted" versus "nothing focused" is the first thing
        // to know when this fails.
        println!("AXIsProcessTrusted={}", crate::mac_ax::is_process_trusted());
        let system_wide = AxElement::system_wide().expect("system AX element");
        let result = system_wide.attribute("AXFocusedUIElement");
        let status = result.as_ref().err().copied().unwrap_or(AX_SUCCESS);
        println!(
            "AXFocusedUIElement status={status} null={}",
            !matches!(result, Ok(Some(_)))
        );
        let element = match std::env::var("VOICEX_LIVE_PID") {
            Ok(pid) => FocusedElement::read_in_application(pid.parse().expect("pid"))
                .expect("no focused element in that application"),
            Err(_) => FocusedElement::read()
                .unwrap_or_else(|_| panic!("accessibility API disabled for the test binary"))
                .expect("no focused element"),
        };
        println!(
            "focused role={:?} subrole={:?}",
            element.role(),
            element.subrole()
        );
        let direct = element.selected_text();
        println!(
            "AXSelectedText: {} status={}",
            direct.kind(),
            direct.status()
        );
        let attributes = element.selection_attributes().unwrap();
        println!("attributes: {attributes:?}");
        let marker = element.selected_text_via_marker_range();
        println!("marker range: {} status={}", marker.kind(), marker.status());
        if let AttributeRead::Text(text) = &marker {
            println!("marker text ({} chars): {:?}", text.chars().count(), text);
        }
        assert!(
            attributes.selected_text_marker_range,
            "the focused element does not advertise AXSelectedTextMarkerRange"
        );
        assert!(
            matches!(marker, AttributeRead::Text(_)),
            "marker range produced no text"
        );
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn manual_accessibility_is_an_allow_list_not_a_rule_for_electron() {
        // Writing this attribute changes the target application's state, so it
        // is limited to applications shown to need it. Chrome and at least one
        // other Electron app serve AXSelectedText untouched (plan §5.1, §5.4),
        // and poking those would be a side effect that buys nothing.
        assert!(needs_manual_accessibility(Some("com.microsoft.VSCode")));
        assert!(!needs_manual_accessibility(Some("com.google.Chrome")));
        assert!(!needs_manual_accessibility(Some(
            "com.anthropic.claudefordesktop"
        )));
        assert!(
            !needs_manual_accessibility(None),
            "unknown app: leave alone"
        );
    }

    #[test]
    fn attribute_probe_separates_standard_range_from_the_webkit_marker_range() {
        // A WebKit web area: it offers the marker API instead of the standard
        // range, which is exactly the case where phase 1's range layer would not
        // have helped (plan §5).
        let web_area = SelectionAttributes::from_names(&names(&[
            "AXRole",
            "AXSelectedTextMarkerRange",
            "AXValue",
        ]));
        assert!(web_area.enumerated);
        assert!(!web_area.selected_text);
        assert!(!web_area.selected_text_range);
        assert!(web_area.selected_text_marker_range);

        let text_area = SelectionAttributes::from_names(&names(&[
            "AXRole",
            "AXSelectedText",
            "AXSelectedTextRange",
        ]));
        assert!(text_area.selected_text);
        assert!(text_area.selected_text_range);
        assert!(!text_area.selected_text_marker_range);
    }

    #[test]
    fn an_element_that_refuses_enumeration_is_not_mistaken_for_one_with_no_attributes() {
        // Both report every flag false; only `enumerated` says whether that is a
        // fact about the element or a failed query.
        assert!(!SelectionAttributes::default().enumerated);
        assert!(SelectionAttributes::from_names(&names(&["AXRole"])).enumerated);
    }

    #[test]
    fn missing_metadata_can_fall_through_but_revoked_permission_cannot() {
        assert!(matches!(
            optional::<Vec<String>>(Err(AX_DISABLED)),
            Err(SelectionError::PermissionDenied)
        ));
        assert!(
            optional::<Vec<String>>(Err(K_AX_ERROR_ATTRIBUTE_UNSUPPORTED))
                .unwrap()
                .is_none()
        );
        assert!(optional::<String>(Err(AX_NO_VALUE)).unwrap().is_none());
    }

    #[test]
    fn empty_keeps_the_status_that_produced_it() {
        // "Answered with an empty string" and "has no value" both read as empty
        // but are different facts about the control.
        assert_eq!(AttributeRead::Empty(AX_SUCCESS).kind(), "empty");
        assert_eq!(AttributeRead::Empty(AX_SUCCESS).status(), 0);
        assert_eq!(AttributeRead::Empty(AX_NO_VALUE).status(), AX_NO_VALUE);
    }

    #[test]
    fn unsupported_keeps_the_underlying_error_apart() {
        // Both fall back to Copy, but only the first means the role genuinely
        // does not implement the attribute.
        let unsupported = AttributeRead::Unsupported(K_AX_ERROR_ATTRIBUTE_UNSUPPORTED);
        let not_implemented = AttributeRead::Unsupported(K_AX_ERROR_NOT_IMPLEMENTED);
        assert_eq!(unsupported.kind(), not_implemented.kind());
        assert_ne!(unsupported.status(), not_implemented.status());
    }

    #[test]
    fn direct_and_marker_results_keep_distinct_failure_and_empty_states() {
        assert!(matches!(
            FocusedElement::from_focus(Err(AX_DISABLED)),
            Err(SelectionError::PermissionDenied)
        ));
        assert!(matches!(
            string_result(Err(AX_DISABLED)),
            AttributeRead::ApiDisabled
        ));
        assert!(matches!(
            string_result(Err(AX_NO_VALUE)),
            AttributeRead::Empty(AX_NO_VALUE)
        ));
        assert!(matches!(
            string_result(Ok(None)),
            AttributeRead::Unsupported(AX_SUCCESS)
        ));
        let text = |s| string_result(Ok(Some(CFString::new(s).into_CFType())));
        assert!(matches!(text(""), AttributeRead::Empty(AX_SUCCESS)));
        assert!(matches!(text("划词"), AttributeRead::Text(t) if t == "划词"));
        let number = core_foundation::number::CFNumber::from(7_i32);
        assert!(matches!(
            string_result(Ok(Some(number.into_CFType()))),
            AttributeRead::Unsupported(WRONG_TYPE_STATUS)
        ));
    }
}
