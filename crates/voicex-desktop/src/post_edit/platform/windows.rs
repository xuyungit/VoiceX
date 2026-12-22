use std::sync::Arc;
use std::time::Instant;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::{VT_BOOL, VT_UNKNOWN, VariantClear};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement,
    IUIAutomationTextEditPattern, IUIAutomationTextPattern, IUIAutomationTextPattern2,
    IUIAutomationTextRange, IUIAutomationValuePattern, TextPatternRangeEndpoint_End,
    TextPatternRangeEndpoint_Start, TextUnit_Character,
    UIA_ComboBoxControlTypeId as UIA_COMBO_BOX_CONTROL_TYPE_ID,
    UIA_DocumentControlTypeId as UIA_DOCUMENT_CONTROL_TYPE_ID,
    UIA_EditControlTypeId as UIA_EDIT_CONTROL_TYPE_ID,
    UIA_GroupControlTypeId as UIA_GROUP_CONTROL_TYPE_ID, UIA_IsReadOnlyAttributeId,
    UIA_PaneControlTypeId, UIA_TextControlTypeId as UIA_TEXT_CONTROL_TYPE_ID,
    UIA_TextEditPatternId, UIA_TextPattern2Id, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::core::{BSTR, Interface};

use super::window::{CONTEXT_UNITS, EdgeGuards, MAX_UNITS};
use super::{OwnedSnapshot, ReadError};
use events::Subscription;

mod events;

pub(super) struct NativeReader {
    events: Arc<super::EventSignal>,
    subscription: Option<Subscription>,
    automation: Result<IUIAutomation, i32>,
    initialized: bool,
    target: Option<(u64, u64, Editor)>,
    window: Option<IUIAutomationTextRange>,
    clipped_edges: (bool, bool),
    guards: EdgeGuards,
}

impl NativeReader {
    pub(super) fn set_events(&mut self, events: Arc<super::EventSignal>) {
        self.events = events;
    }
    pub(super) fn clear(&mut self) {
        self.subscription = None;
        self.target = None;
        self.window = None;
        self.clipped_edges = (false, false);
        self.guards = EdgeGuards::default();
    }
    pub(super) fn new() -> Self {
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let automation = if initialized {
            (|| -> windows::core::Result<IUIAutomation> {
                let automation: IUIAutomation =
                    unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }?;
                let bounded = automation.cast::<IUIAutomation2>()?;
                unsafe {
                    bounded.SetConnectionTimeout(200)?;
                    bounded.SetTransactionTimeout(200)?;
                }
                Ok(automation)
            })()
            .map_err(|e| e.code().0)
        } else {
            Err(-1)
        };
        Self {
            events: Arc::default(),
            subscription: None,
            automation,
            initialized,
            target: None,
            window: None,
            clipped_edges: (false, false),
            guards: EdgeGuards::default(),
        }
    }

    pub(super) fn capture(
        &mut self,
        generation: u64,
        expected_pid: u32,
        lookbehind: usize,
    ) -> Result<OwnedSnapshot, ReadError> {
        self.clear();
        let automation = self
            .automation
            .as_ref()
            .map_err(|e| ReadError::Native(*e))?;
        let raw = unsafe { automation.GetFocusedElement() }.map_err(native)?;
        if unsafe { raw.CurrentProcessId() }.map_err(native)? as u32 != expected_pid {
            return Err(ReadError::TargetChanged);
        }
        let editor = resolve_editable_focus(automation, raw, expected_pid)?;
        self.target = Some((generation, super::target_token(), editor));
        let mut snapshot = self.read_inner(generation, Some(lookbehind))?;
        let (_, _, editor) = self.target.as_ref().ok_or(ReadError::TargetChanged)?;
        match Subscription::new(
            self.automation
                .as_ref()
                .map_err(|e| ReadError::Native(*e))?,
            editor,
            self.events.clone(),
            generation,
        ) {
            Ok(subscription) => {
                self.subscription = Some(subscription);
                snapshot.event_driven = true;
            }
            Err(error) => log::debug!("Post-edit UIA subscription unavailable: {:?}", error.code()),
        }
        Ok(snapshot)
    }

    pub(super) fn reframe(
        &mut self,
        generation: u64,
        target: u64,
        lookbehind: usize,
    ) -> Result<OwnedSnapshot, ReadError> {
        let (_, token, _) = self.target.as_ref().ok_or(ReadError::TargetChanged)?;
        if *token != target {
            return Err(ReadError::TargetChanged);
        }
        self.read_inner(generation, Some(lookbehind))
    }

    pub(super) fn read(&mut self, generation: u64) -> Result<OwnedSnapshot, ReadError> {
        self.read_inner(generation, None)
    }

    fn read_inner(
        &mut self,
        generation: u64,
        lookbehind: Option<usize>,
    ) -> Result<OwnedSnapshot, ReadError> {
        let automation = self
            .automation
            .as_ref()
            .map_err(|e| ReadError::Native(*e))?;
        let (target_generation, token, editor) =
            self.target.as_ref().ok_or(ReadError::TargetChanged)?;
        if *target_generation != generation {
            return Err(ReadError::StaleGeneration);
        }
        let before = editor.check_live(automation)?;
        let (text, selection_utf16, reset_detection) = if let Some(pattern) = &editor.text {
            let document = before.document.as_ref().ok_or(ReadError::Unsupported)?;
            if let Some(lookbehind) = lookbehind {
                let selected = single_selection(automation, editor, pattern)?;
                let (window, clipped) = local_window(&selected, document, lookbehind)?;
                self.window = Some(window);
                self.clipped_edges = clipped;
                self.guards = EdgeGuards::default();
            }
            let local = self.window.as_ref().ok_or(ReadError::TargetChanged)?;
            let window = if self.clipped_edges == (false, false) {
                document
            } else {
                local
            };
            // Keep true document edges attached, including a degenerate empty
            // field before injection. Clipped interior edges stay native anchors.
            unsafe {
                if self.clipped_edges == (false, true) {
                    window
                        .MoveEndpointByRange(
                            TextPatternRangeEndpoint_Start,
                            document,
                            TextPatternRangeEndpoint_Start,
                        )
                        .map_err(native)?;
                }
                if self.clipped_edges == (true, false) {
                    window
                        .MoveEndpointByRange(
                            TextPatternRangeEndpoint_End,
                            document,
                            TextPatternRangeEndpoint_End,
                        )
                        .map_err(native)?;
                }
            }
            // Either a bounded whole field or a retained local range.
            // Never request an unbounded document or prefix.
            let mut text =
                bounded_text(unsafe { window.GetText((MAX_UNITS + 1) as i32) }.map_err(native)?)?;
            if text.is_empty()
                && unsafe {
                    document.CompareEndpoints(
                        TextPatternRangeEndpoint_Start,
                        document,
                        TextPatternRangeEndpoint_End,
                    )
                }
                .map_err(native)?
                    != 0
            {
                return Err(ReadError::WindowChanged);
            }
            let selected = single_selection(automation, editor, pattern)?;
            let selection_utf16 = read_selection(
                automation,
                editor,
                window,
                &selected,
                &text,
                self.clipped_edges,
            )?;
            self.guards
                .check(&text, self.clipped_edges.0, self.clipped_edges.1)?;
            // Resets are only recognised in a whole, bounded field whose provider
            // reports per-range editability; otherwise the observation keeps its
            // wholesale-replacement guard.
            let reset_detection =
                self.clipped_edges == (false, false) && before.read_only != ReadOnly::Unsupported;
            if reset_detection && super::empty_caret_prefix(&text, &selection_utf16) {
                check_hint(automation, editor, window, &mut text)?;
            }
            (text, Some(selection_utf16), reset_detection)
        } else {
            let value = editor.value.as_ref().ok_or(ReadError::Unsupported)?;
            let text = bounded_text(unsafe { value.CurrentValue() }.map_err(native)?)?;
            let selection = super::selection_for_value_only(text.is_empty())
                .or_else(|| lookbehind.and_then(|_| edit_selection(&editor.element, editor.pid)));
            (text, selection, false)
        };
        let after = editor.check_live(automation)?;
        Ok(OwnedSnapshot {
            target: *token,
            process_id: editor.pid,
            text,
            selection_utf16,
            read_at: Instant::now(),
            event_driven: self.subscription.is_some(),
            composition: if before.composition == after.composition {
                before.composition
            } else {
                super::CompositionState::Unknown
            },
            reset_detection,
        })
    }
}

fn check_hint(
    automation: &IUIAutomation,
    editor: &Editor,
    window: &IUIAutomationTextRange,
    text: &mut String,
) -> Result<(), ReadError> {
    if text.chars().all(super::super::range::is_blank) {
        return Ok(());
    }
    // A mixed/unsupported attribute does not establish a reset. Require
    // a caret before an explicitly read-only text range, not after an
    // atomic mention or alongside ordinary editable text.
    // Exclude generated surrounding line breaks, whose editability can
    // differ from the hint. Search only the bounded, whole-field window.
    let needle = BSTR::from(text.trim_matches(super::super::range::is_blank));
    let mut raw = std::ptr::null_mut();
    // S_OK + null means that a concurrent edit removed the text. The
    // generated wrapper cannot represent that successful no-match.
    unsafe {
        (window.vtable().FindText)(
            window.as_raw(),
            std::mem::transmute_copy(&needle),
            false.into(),
            false.into(),
            &mut raw,
        )
    }
    .ok()
    .map_err(native)?;
    if raw.is_null() {
        // Chromium represents an empty editable field as a synthetic
        // object. A literal U+FFFC is searchable; an embedded object
        // has a child. Never strip these from ordinary text.
        if editor.chromium && text == "\u{fffc}" {
            let empty = match &editor.value {
                Some(value) => unsafe { value.CurrentValue() }.map_err(native)?.is_empty(),
                None => {
                    // TextRange.GetChildren may omit an embedded image.
                    let walker = unsafe { automation.RawViewWalker() }.map_err(native)?;
                    match unsafe { walker.GetFirstChildElement(&editor.element) } {
                        Err(error) if error.code().is_ok() => true,
                        Err(error) => return Err(native(error)),
                        Ok(_) => false,
                    }
                }
            };
            if empty {
                text.clear();
                return Ok(());
            }
        }
        return Err(ReadError::WindowChanged);
    }
    let display = unsafe { IUIAutomationTextRange::from_raw(raw) };
    if read_only_attribute(automation, &display)? == ReadOnly::Yes {
        return Err(ReadError::FieldCleared);
    }

    Ok(())
}

impl Drop for NativeReader {
    fn drop(&mut self) {
        self.clear();
        // Release the COM client on this worker before leaving its apartment.
        self.automation = Err(-1);
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadOnly {
    Yes,
    No,
    Mixed,
    Unsupported,
}

fn read_only_attribute(
    automation: &IUIAutomation,
    range: &IUIAutomationTextRange,
) -> Result<ReadOnly, ReadError> {
    let mut value =
        unsafe { range.GetAttributeValue(UIA_IsReadOnlyAttributeId) }.map_err(native)?;
    let inner = unsafe { &value.Anonymous.Anonymous };
    let attribute = if inner.vt == VT_BOOL {
        if unsafe { inner.Anonymous.boolVal }.as_bool() {
            ReadOnly::Yes
        } else {
            ReadOnly::No
        }
    } else if inner.vt == VT_UNKNOWN {
        // Mixed and not-supported are both COM sentinels, told apart by identity.
        let mixed = unsafe { automation.ReservedMixedAttributeValue() }.map_err(native)?;
        let sentinel = unsafe { &inner.Anonymous.punkVal };
        if sentinel
            .as_ref()
            .is_some_and(|value| value.as_raw() == mixed.as_raw())
        {
            ReadOnly::Mixed
        } else {
            ReadOnly::Unsupported
        }
    } else {
        ReadOnly::Unsupported
    };
    unsafe { VariantClear(&mut value) }.map_err(native)?;
    Ok(attribute)
}

fn single_selection(
    automation: &IUIAutomation,
    editor: &Editor,
    pattern: &IUIAutomationTextPattern,
) -> Result<IUIAutomationTextRange, ReadError> {
    let selections = unsafe { pattern.GetSelection() }.map_err(native)?;
    match unsafe { selections.Length() }.map_err(native)? {
        1 => unsafe { selections.GetElement(0) }.map_err(native),
        0 => {
            // Some providers expose only the active caret. Never substitute
            // it for a multi-selection or follow it into a different field.
            let Some(pattern): Option<IUIAutomationTextPattern2> =
                optional_pattern(&editor.element, UIA_TextPattern2Id)?
            else {
                return Err(ReadError::NoValue);
            };
            let mut active = Default::default();
            let caret = match unsafe { pattern.GetCaretRange(&mut active) } {
                Ok(caret) => caret,
                Err(e) if e.code().is_ok() => return Err(ReadError::NoValue),
                Err(e) => return Err(native(e)),
            };
            if !active.as_bool() || !editor.owns_range(automation, &caret)? || !collapsed(&caret)? {
                return Err(ReadError::NoValue);
            }
            Ok(caret)
        }
        count => {
            log::info!("Post-edit UIA unsupported: selection_count={count}");
            Err(ReadError::Unsupported)
        }
    }
}

fn local_window(
    selected: &IUIAutomationTextRange,
    document: &IUIAutomationTextRange,
    lookbehind: usize,
) -> Result<(IUIAutomationTextRange, (bool, bool)), ReadError> {
    let window = unsafe { selected.Clone() }.map_err(native)?;
    let lookbehind = i32::try_from(lookbehind).map_err(|_| ReadError::TooLarge)?;
    unsafe {
        window
            .MoveEndpointByUnit(
                TextPatternRangeEndpoint_Start,
                TextUnit_Character,
                -lookbehind,
            )
            .map_err(native)?;
        window
            .MoveEndpointByUnit(
                TextPatternRangeEndpoint_End,
                TextUnit_Character,
                CONTEXT_UNITS as i32,
            )
            .map_err(native)?;
    }
    let clipped_edges = (
        unsafe {
            window.CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                document,
                TextPatternRangeEndpoint_Start,
            )
        }
        .map_err(native)?
            > 0,
        unsafe {
            window.CompareEndpoints(
                TextPatternRangeEndpoint_End,
                document,
                TextPatternRangeEndpoint_End,
            )
        }
        .map_err(native)?
            < 0,
    );
    Ok((window, clipped_edges))
}

fn collapsed(range: &IUIAutomationTextRange) -> Result<bool, ReadError> {
    unsafe {
        range.CompareEndpoints(
            TextPatternRangeEndpoint_Start,
            range,
            TextPatternRangeEndpoint_End,
        )
    }
    .map(|order| order == 0)
    .map_err(native)
}

fn composition_state(automation: &IUIAutomation, editor: &Editor) -> super::CompositionState {
    use super::CompositionState;
    let Some(pattern) = &editor.composition else {
        return CompositionState::Unknown;
    };
    // S_OK + null means no composition. windows-rs maps a null interface
    // to an error with a success code.
    let range = match unsafe { pattern.GetActiveComposition() } {
        Ok(range) => range,
        Err(error) if error.code().is_ok() => return CompositionState::Inactive,
        Err(_) => return CompositionState::Unknown,
    };
    // On Chromium an old composition can outlive the edited text. Resolving
    // its owner first normalizes stale endpoints. Never dismiss a nonempty
    // marked range, or infer an empty one if ownership/width is uncertain.
    if editor.chromium
        && matches!(editor.owns_range(automation, &range), Ok(true))
        && matches!(collapsed(&range), Ok(true))
    {
        return CompositionState::Unknown;
    }
    CompositionState::Active
}

fn native(error: windows::core::Error) -> ReadError {
    ReadError::Native(error.code().0)
}

fn same_focus(automation: &IUIAutomation, element: &IUIAutomationElement) -> Result<(), ReadError> {
    let focused = unsafe { automation.GetFocusedElement() }.map_err(native)?;
    if unsafe { automation.CompareElements(element, &focused) }
        .map_err(native)?
        .as_bool()
    {
        return Ok(());
    }
    let expected_pid = unsafe { element.CurrentProcessId() }.map_err(native)? as u32;
    if unsafe { focused.CurrentProcessId() }.map_err(native)? as u32 != expected_pid {
        return Err(ReadError::TargetChanged);
    }
    let resolved = resolve_editable_focus(automation, focused, expected_pid)?;
    if !unsafe { automation.CompareElements(element, &resolved.element) }
        .map_err(native)?
        .as_bool()
    {
        return Err(ReadError::TargetChanged);
    }
    Ok(())
}

fn check_not_password(element: &IUIAutomationElement) -> Result<(), ReadError> {
    // Any failure to establish the password property denies access to text.
    if unsafe { element.CurrentIsPassword() }
        .map_err(|_| ReadError::SecurityUnknown)?
        .as_bool()
    {
        return Err(ReadError::SecureInput);
    }
    Ok(())
}

// Retain only control capabilities. Focus, security, editability and IME
// state are checked afresh on both sides of each text read.
struct Editor {
    element: IUIAutomationElement,
    pid: u32,
    text: Option<IUIAutomationTextPattern>,
    value: Option<IUIAutomationValuePattern>,
    composition: Option<IUIAutomationTextEditPattern>,
    chromium: bool,
    checks: windows::Win32::UI::Accessibility::IUIAutomationCacheRequest,
}

struct LiveState {
    composition: super::CompositionState,
    document: Option<IUIAutomationTextRange>,
    read_only: ReadOnly,
}

fn optional_pattern<T: Interface>(
    element: &IUIAutomationElement,
    id: windows::Win32::UI::Accessibility::UIA_PATTERN_ID,
) -> Result<Option<T>, ReadError> {
    use windows::Win32::{Foundation::E_NOINTERFACE, UI::Accessibility::UIA_E_NOTSUPPORTED};
    match unsafe { element.GetCurrentPatternAs(id) } {
        Ok(pattern) => Ok(Some(pattern)),
        // Unsupported patterns can return S_OK with a null pointer.
        Err(error)
            if error.code().is_ok()
                || error.code() == E_NOINTERFACE
                || error.code().0 as u32 == UIA_E_NOTSUPPORTED =>
        {
            Ok(None)
        }
        Err(error) => Err(native(error)),
    }
}

impl Editor {
    fn new(
        automation: &IUIAutomation,
        element: IUIAutomationElement,
        pid: u32,
    ) -> Result<Self, ReadError> {
        check_not_password(&element)?;
        let kind = unsafe { element.CurrentControlType() }.map_err(native)?;
        let chromium = unsafe { element.CurrentFrameworkId() }.is_ok_and(|id| id == "Chrome");
        // During Chromium's first accessibility-tree activation only the
        // non-focusable host View may exist. Let baseline verification retry.
        if chromium
            && kind == UIA_PaneControlTypeId
            && !unsafe { element.CurrentIsKeyboardFocusable() }
                .map_err(native)?
                .as_bool()
            && unsafe { element.CurrentClassName() }.is_ok_and(|name| name == "View")
        {
            return Err(ReadError::NoValue);
        }
        if !(matches!(
            kind,
            UIA_EDIT_CONTROL_TYPE_ID | UIA_DOCUMENT_CONTROL_TYPE_ID | UIA_COMBO_BOX_CONTROL_TYPE_ID
        ) || (chromium && kind == UIA_GROUP_CONTROL_TYPE_ID))
        {
            log::info!(
                "Post-edit UIA unsupported: control_type={} chromium={chromium}",
                kind.0
            );
            return Err(ReadError::Unsupported);
        }
        // Batch the three live properties into one cross-process request.
        // Only the property list is retained, never cached security values.
        use windows::Win32::UI::Accessibility::{
            UIA_ControlTypePropertyId, UIA_IsKeyboardFocusablePropertyId, UIA_IsPasswordPropertyId,
        };
        let checks = unsafe { automation.CreateCacheRequest() }.map_err(native)?;
        for property in [
            UIA_IsPasswordPropertyId,
            UIA_IsKeyboardFocusablePropertyId,
            UIA_ControlTypePropertyId,
        ] {
            unsafe { checks.AddProperty(property) }.map_err(native)?;
        }
        Ok(Self {
            checks,
            text: optional_pattern(&element, UIA_TextPatternId)?,
            value: optional_pattern(&element, UIA_ValuePatternId)?,
            composition: optional_pattern(&element, UIA_TextEditPatternId)?,
            element,
            pid,
            chromium,
        })
    }

    // Chromium can expose the caret's owner as a text leaf in a paragraph.
    // Only traverse passive text/group nodes inside this exact editor.
    fn owns_range(
        &self,
        automation: &IUIAutomation,
        range: &IUIAutomationTextRange,
    ) -> Result<bool, ReadError> {
        let mut owner = unsafe { range.GetEnclosingElement() }.map_err(native)?;
        if unsafe { automation.CompareElements(&self.element, &owner) }
            .map_err(native)?
            .as_bool()
        {
            return Ok(true);
        }
        let walker = unsafe { automation.RawViewWalker() }.map_err(native)?;
        for _ in 0..4 {
            check_not_password(&owner)?;
            if unsafe { owner.CurrentProcessId() }.map_err(native)? as u32 != self.pid
                || !matches!(
                    unsafe { owner.CurrentControlType() }.map_err(native)?,
                    UIA_TEXT_CONTROL_TYPE_ID | UIA_GROUP_CONTROL_TYPE_ID
                )
                || unsafe { owner.CurrentIsKeyboardFocusable() }
                    .map_err(native)?
                    .as_bool()
            {
                return Ok(false);
            }
            owner = unsafe { walker.GetParentElement(&owner) }.map_err(native)?;
            if unsafe { automation.CompareElements(&self.element, &owner) }
                .map_err(native)?
                .as_bool()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn check_live(&self, automation: &IUIAutomation) -> Result<LiveState, ReadError> {
        same_focus(automation, &self.element)?;
        let live = unsafe { self.element.BuildUpdatedCache(&self.checks) }.map_err(native)?;
        if unsafe { live.CachedIsPassword() }
            .map_err(|_| ReadError::SecurityUnknown)?
            .as_bool()
        {
            return Err(ReadError::SecureInput);
        }
        if !unsafe { live.CachedIsKeyboardFocusable() }
            .map_err(native)?
            .as_bool()
        {
            log::info!("Post-edit UIA unsupported: not focusable");
            return Err(ReadError::Unsupported);
        }
        let kind = unsafe { live.CachedControlType() }.map_err(native)?;
        if let Some(value) = &self.value {
            if unsafe { value.CurrentIsReadOnly() }
                .map_err(native)?
                .as_bool()
            {
                log::info!("Post-edit UIA unsupported: read-only value");
                return Err(ReadError::Unsupported);
            }
        }
        let document = self
            .text
            .as_ref()
            .map(|text| unsafe { text.DocumentRange() })
            .transpose()
            .map_err(native)?;
        let read_only = if let Some(document) = &document {
            read_only_attribute(automation, document)?
        } else {
            ReadOnly::Unsupported
        };
        if read_only == ReadOnly::Yes {
            log::info!("Post-edit UIA unsupported: read-only text");
            return Err(ReadError::Unsupported);
        }
        let editable = match kind {
            UIA_EDIT_CONTROL_TYPE_ID => self.text.is_some() || self.value.is_some(),
            UIA_COMBO_BOX_CONTROL_TYPE_ID => self.text.is_some(),
            UIA_DOCUMENT_CONTROL_TYPE_ID => read_only == ReadOnly::No || self.value.is_some(),
            // Chromium exposes a contenteditable div as Group. Require
            // explicit writable text, never a focusable container alone.
            UIA_GROUP_CONTROL_TYPE_ID => self.chromium && read_only == ReadOnly::No,
            _ => false,
        };
        if !editable {
            log::info!(
                "Post-edit UIA unsupported: control_type={} chromium={} text={} value={} writable_text={}",
                kind.0,
                self.chromium,
                self.text.is_some(),
                self.value.is_some(),
                read_only == ReadOnly::No
            );
            return Err(ReadError::Unsupported);
        }
        let composition = composition_state(automation, self);
        if composition == super::CompositionState::Active {
            return Err(ReadError::CompositionActive);
        }
        Ok(LiveState {
            composition,
            document,
            read_only,
        })
    }
}

fn resolve_editable_focus(
    automation: &IUIAutomation,
    element: IUIAutomationElement,
    expected_pid: u32,
) -> Result<Editor, ReadError> {
    if unsafe { element.CurrentControlType() }.map_err(native)? != UIA_TEXT_CONTROL_TYPE_ID {
        return Editor::new(automation, element, expected_pid);
    }
    // Only climb from inline text inside the same editor.
    check_not_password(&element)?;
    let walker = unsafe { automation.ControlViewWalker() }.map_err(native)?;
    let mut current = element;
    for _ in 0..4 {
        let Ok(parent) = (unsafe { walker.GetParentElement(&current) }) else {
            break;
        };
        if unsafe { parent.CurrentProcessId() }.map_err(native)? as u32 != expected_pid {
            break;
        }
        match Editor::new(automation, parent.clone(), expected_pid) {
            Err(ReadError::Unsupported) => current = parent,
            result => return result,
        }
    }
    Err(ReadError::Unsupported)
}

fn read_selection(
    automation: &IUIAutomation,
    editor: &Editor,
    window: &IUIAutomationTextRange,
    selected: &IUIAutomationTextRange,
    text: &str,
    clipped: (bool, bool),
) -> Result<std::ops::Range<usize>, ReadError> {
    use windows::Win32::UI::Accessibility::TextPatternRangeEndpoint;
    let start = TextPatternRangeEndpoint_Start;
    let end = TextPatternRangeEndpoint_End;
    let before = unsafe { selected.CompareEndpoints(start, window, start) }.map_err(native)? < 0;
    let after = unsafe { selected.CompareEndpoints(end, window, end) }.map_err(native)? > 0;
    if before || after {
        // Chromium can order two representations of the same text boundary
        // differently. Only accept endpoints owned by this exact editor at
        // real document edges, and still verify the actual text prefixes.
        if !editor.chromium || (before && after) || (before && clipped.0) || (after && clipped.1) {
            return Err(ReadError::WindowChanged);
        }
        if !editor.owns_range(automation, selected)? || !collapsed(selected)? {
            return Err(ReadError::WindowChanged);
        }
        // The endpoint comparison disagrees with the document. Check both
        // halves independently. A clipped window must never request a full value.
        let suffix = unsafe { window.Clone() }.map_err(native)?;
        unsafe { suffix.MoveEndpointByRange(start, selected, end) }.map_err(native)?;
        let tail =
            bounded_text(unsafe { suffix.GetText((MAX_UNITS + 1) as i32) }.map_err(native)?)?;
        if tail != if before { text } else { "" } {
            return Err(ReadError::WindowChanged);
        }
        if clipped == (false, false) {
            if let Some(value) = &editor.value {
                if bounded_text(unsafe { value.CurrentValue() }.map_err(native)?)? != text {
                    return Err(ReadError::WindowChanged);
                }
            }
        }
    }
    let offset = |endpoint: TextPatternRangeEndpoint| -> Result<usize, ReadError> {
        let prefix = unsafe { window.Clone() }.map_err(native)?;
        unsafe { prefix.MoveEndpointByRange(end, selected, endpoint) }.map_err(native)?;
        let value = unsafe { prefix.GetText((MAX_UNITS + 1) as i32) }.map_err(native)?;
        let units = value.len();
        if !text.starts_with(&bounded_text(value)?) {
            return Err(ReadError::WindowChanged);
        }
        Ok(units)
    };
    let left = offset(start)?;
    let right = if before || after || collapsed(selected)? {
        left
    } else {
        offset(end)?
    };
    if left > right || (before && left != 0) || (after && right != text.encode_utf16().count()) {
        return Err(ReadError::WindowChanged);
    }
    Ok(left..right)
}

// UIA often exposes Win32 EDIT as ValuePattern only. Ask only for its
// packed caret offsets when anchoring, without passing cross-process pointers.
// Both offsets fit in 16 bits for the bounded values we accept.
fn edit_selection(element: &IUIAutomationElement, pid: u32) -> Option<std::ops::Range<usize>> {
    use windows_sys::Win32::UI::Controls::EM_GETSEL;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, RealGetWindowClassW, SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT,
        SendMessageTimeoutW,
    };
    let hwnd = unsafe { element.CurrentNativeWindowHandle() }.ok()?.0;
    let mut owner = 0;
    if hwnd.is_null() || unsafe { GetWindowThreadProcessId(hwnd, &mut owner) } == 0 || pid != owner
    {
        return None;
    }
    let mut class = [0u16; 32];
    let n = unsafe { RealGetWindowClassW(hwnd, class.as_mut_ptr(), class.len() as u32) };
    if !class[..n as usize]
        .iter()
        .copied()
        .eq("Edit".encode_utf16())
    {
        return None;
    }
    let mut selection = 0;
    if unsafe {
        SendMessageTimeoutW(
            hwnd,
            EM_GETSEL,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            20,
            &mut selection,
        )
    } == 0
        || selection as u32 == u32::MAX
    {
        return None;
    }
    Some((selection & 0xffff)..(selection >> 16))
}

fn bounded_text(text: BSTR) -> Result<String, ReadError> {
    if text.len() > MAX_UNITS {
        Err(ReadError::TooLarge)
    } else {
        String::from_utf16(&text).map_err(|_| ReadError::WindowChanged)
    }
}
