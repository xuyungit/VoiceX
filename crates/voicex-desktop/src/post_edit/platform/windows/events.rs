use super::super::{COMPOSITION_FINALIZED, EventSignal, FOCUS_CHANGED, TEXT_CHANGED};
use std::sync::Arc;
use windows::Win32::System::{Com::SAFEARRAY, Variant::VARIANT};
use windows::Win32::UI::Accessibility::*;
use windows::core::{Interface, Ref, Result, implement};

// UIA may finish delivering a callback after removal. Only the generation
// and wake signal cross threads. Never inspect the sender or event payload.
#[implement(
    IUIAutomationEventHandler,
    IUIAutomationPropertyChangedEventHandler,
    IUIAutomationTextEditTextChangedEventHandler
)]
struct Changed {
    events: Arc<EventSignal>,
    generation: u64,
}

impl IUIAutomationEventHandler_Impl for Changed_Impl {
    fn HandleAutomationEvent(&self, _: Ref<IUIAutomationElement>, _: UIA_EVENT_ID) -> Result<()> {
        self.events.notify(self.generation, TEXT_CHANGED);
        Ok(())
    }
}

impl IUIAutomationPropertyChangedEventHandler_Impl for Changed_Impl {
    fn HandlePropertyChangedEvent(
        &self,
        _: Ref<IUIAutomationElement>,
        property: UIA_PROPERTY_ID,
        _: &VARIANT,
    ) -> Result<()> {
        let flag = if property == UIA_HasKeyboardFocusPropertyId {
            FOCUS_CHANGED
        } else {
            TEXT_CHANGED
        };
        self.events.notify(self.generation, flag);
        Ok(())
    }
}

impl IUIAutomationTextEditTextChangedEventHandler_Impl for Changed_Impl {
    fn HandleTextEditTextChangedEvent(
        &self,
        _: Ref<IUIAutomationElement>,
        _: TextEditChangeType,
        _: *const SAFEARRAY,
    ) -> Result<()> {
        self.events
            .notify(self.generation, TEXT_CHANGED | COMPOSITION_FINALIZED);
        Ok(())
    }
}

pub(super) struct Subscription {
    client: IUIAutomation6,
    element: IUIAutomationElement,
    group: IUIAutomationEventHandlerGroup,
}

impl Subscription {
    pub(super) fn new(
        automation: &IUIAutomation,
        editor: &super::Editor,
        events: Arc<EventSignal>,
        generation: u64,
    ) -> Result<Self> {
        let client = automation.cast::<IUIAutomation6>()?;
        let handler: IUIAutomationEventHandler = Changed { events, generation }.into();
        let group = unsafe { client.CreateEventHandlerGroup()? };
        // Value changes can carry the entire field. Prefer payload-free
        // TextChanged wherever the control supports text ranges.
        let mut properties = vec![UIA_HasKeyboardFocusPropertyId];
        unsafe {
            if editor.text.is_some() {
                group.AddAutomationEventHandler(
                    UIA_Text_TextChangedEventId,
                    TreeScope_Element,
                    None,
                    &handler,
                )?;
            } else {
                properties.push(UIA_ValueValuePropertyId);
            }
            group.AddPropertyChangedEventHandler(
                TreeScope_Element,
                None,
                &handler.cast::<IUIAutomationPropertyChangedEventHandler>()?,
                &properties,
            )?;
            if editor.composition.is_some() {
                group.AddTextEditTextChangedEventHandler(
                    TreeScope_Element,
                    TextEditChangeType_CompositionFinalized,
                    None,
                    &handler.cast::<IUIAutomationTextEditTextChangedEventHandler>()?,
                )?;
            }
            client.AddEventHandlerGroup(&editor.element, &group)?;
        }
        Ok(Self {
            client,
            element: editor.element.clone(),
            group,
        })
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Err(error) = unsafe {
            self.client
                .RemoveEventHandlerGroup(&self.element, &self.group)
        } {
            log::debug!("Post-edit UIA unsubscribe failed: {:?}", error.code());
        }
    }
}
