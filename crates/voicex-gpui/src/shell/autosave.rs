//! Text editors keep the draft until blur. Complete choices can go straight
//! to the same FIFO worker. A reply never replaces an editor being typed in.
use super::*;
use crate::inputs::{Action, Edit, FormBase, FormWrites, Settings};
use gpui_kit::component::{WindowExt, button::ButtonVariant, input::InputEvent};

#[derive(Default)]
pub(super) struct Draft {
    generation: u64,
    dirty: bool,
    pending: usize,
    writes: Option<FormWrites>,
    refresh_after_save: bool,
    error: Option<String>,
}
impl Draft {
    fn changed(&mut self) {
        self.dirty = true;
        self.error = None;
    }
    fn should_flush(&mut self, event: &InputEvent, multiline: bool) -> bool {
        match event {
            InputEvent::Change => {
                self.changed();
                false
            }
            InputEvent::Blur => self.dirty,
            InputEvent::PressEnter { .. } => self.dirty && !multiline,
            InputEvent::Focus => false,
        }
    }
    fn submit(&mut self) -> bool {
        if !std::mem::take(&mut self.dirty) {
            return false;
        }
        if self.generation == 0 {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(1);
            self.generation = NEXT.fetch_add(1, Ordering::Relaxed);
        }
        self.pending += 1;
        true
    }
    fn finish(&mut self, error: Option<String>) -> bool {
        self.pending -= 1;
        if self.pending > 0 || self.dirty {
            return false;
        }
        self.error = error;
        if self.error.is_none() {
            self.writes = None;
        }
        self.error.is_none()
    }
    pub(super) fn saving(&self) -> bool {
        self.pending > 0
    }
    pub(super) fn clean(&self) -> bool {
        !self.dirty && self.pending == 0 && self.error.is_none()
    }
}

pub(super) fn setup_hint(active: Option<&str>, cx: &App) -> Div {
    let Some(name) = active else {
        return inputs::hint(cx, tr("请完成以下配置后使用。")).pb_2();
    };
    let prefix = if crate::i18n::english() {
        "Changes apply when setup is complete. "
    } else {
        "配置完成后自动生效，"
    };
    active_hint(prefix, name, cx)
}

pub(super) fn active_hint(prefix: &str, name: &str, cx: &App) -> Div {
    let current = tr_format!("当前仍使用「{name}」。", "Still using “{name}”.");
    let theme = cx.theme();
    let text = format!("{prefix}{current}");
    let range = prefix.len()..text.len();
    let emphasis = gpui_kit::HighlightStyle {
        color: Some(theme.primary.blend(theme.foreground.opacity(0.22))),
        ..Default::default()
    };
    div()
        .text_size(px(12.))
        .text_color(theme.muted_foreground)
        .child(gpui_kit::StyledText::new(text).with_highlights([(range, emphasis)]))
        .pb_2()
}

impl Shell {
    pub(crate) fn install_settings(&mut self, settings: Settings) {
        self.services.checks.retain_current(&settings.services);
        if self.inputs.replace_settings(settings) {
            self.voice_pickers = None;
            if self.inputs.page == Page::Reading && self.needs_voice_list() {
                let _ = self.bus.try_send(Event::Inputs(Action::LoadVoices));
            }
        }
    }

    pub(crate) fn language_changed(&mut self) {
        // Rebuild localized placeholders only when no draft could be lost.
        for page in [
            Page::Dictionary,
            Page::Rules,
            Page::Recognition,
            Page::Services,
            Page::Polish,
            Page::Reading,
        ] {
            if self.draft_mut(page).is_some_and(|draft| draft.clean()) {
                self.leave_form(page);
            }
        }
        self.voice_pickers = None;
        self.double_tap = None;
        self.status.clear();
    }
    fn form_writes(&mut self, page: Page) -> Option<FormWrites> {
        let draft = self.draft_mut(page)?;
        if let Some(writes) = &draft.writes {
            return Some(writes.clone());
        }
        let initial = FormBase::shown(page, self.inputs.settings.as_ref()?)?;
        let writes = FormWrites::new(initial);
        self.draft_mut(page)?.writes = Some(writes.clone());
        Some(writes)
    }

    pub(crate) fn synced_settings(&mut self, settings: Settings) {
        if self
            .inputs
            .settings
            .as_ref()
            .is_some_and(|p| p.timing.window_ms != settings.timing.window_ms)
        {
            self.double_tap = None;
        }
        for page in [Page::Dictionary, Page::Rules, Page::Polish, Page::Reading] {
            if self.draft_mut(page).is_none() {
                continue;
            }
            let old = self
                .inputs
                .settings
                .as_ref()
                .and_then(|s| FormBase::shown(page, s));
            if old == FormBase::shown(page, &settings) {
                continue;
            }
            let draft = self.draft_mut(page).unwrap();
            if !draft.clean() {
                draft.refresh_after_save = true;
                if draft.writes.is_none() {
                    draft.writes = old.map(FormWrites::new);
                }
            } else if let Some(form) = self
                .dictionary
                .as_mut()
                .filter(|_| page == Page::Dictionary)
            {
                // Keep the in-progress "add word" text and keyboard focus.
                form.words.clone_from(&settings.words);
            } else {
                self.leave_form(page);
            }
        }
        self.install_settings(settings);
    }

    pub(super) fn draft_mut(&mut self, page: Page) -> Option<&mut Draft> {
        match page {
            Page::Dictionary => self.dictionary.as_mut().map(|f| &mut f.save),
            Page::Rules => self.rules.as_mut().map(|f| &mut f.save),
            Page::Recognition => self.asr_form.as_mut().map(|f| &mut f.save),
            Page::Reading => self.speech_form.as_mut().map(|f| &mut f.save),
            Page::Services => self.models.default.as_mut().map(|f| &mut f.save),
            Page::Polish => self.polish_form.as_mut().map(|f| &mut f.save),
            _ => None,
        }
    }
    pub(super) fn save_error(&self, page: Page) -> Option<&str> {
        match page {
            Page::Dictionary => self.dictionary.as_ref()?.save.error.as_deref(),
            Page::Rules => self.rules.as_ref()?.save.error.as_deref(),
            Page::Recognition => self.asr_form.as_ref()?.save.error.as_deref(),
            Page::Reading => self.speech_form.as_ref()?.save.error.as_deref(),
            Page::Services => self.models.default.as_ref()?.save.error.as_deref(),
            Page::Polish => self.polish_form.as_ref()?.save.error.as_deref(),
            _ => None,
        }
    }
    pub(super) fn editor_event(
        &mut self,
        event: &InputEvent,
        multiline: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .draft_mut(self.inputs.page)
            .is_some_and(|state| state.should_flush(event, multiline))
        {
            self.flush_form(cx);
        }
        cx.notify();
    }
    pub(super) fn commit_choice(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.draft_mut(self.inputs.page) {
            state.changed();
            self.flush_form(cx);
            cx.notify();
        }
    }
    pub(crate) fn take_form_edit(&mut self, cx: &App) -> Option<Action> {
        let page = self.inputs.page;
        if !self.draft_mut(page)?.dirty {
            return None;
        }
        // Keep partial input in the page's editor. Navigation must not submit
        // an incomplete destination or discard the editor on a tab change.
        let incomplete = match page {
            Page::Recognition => self
                .asr_form
                .as_ref()?
                .incomplete(&self.inputs.settings.as_ref()?.asr, cx),
            Page::Services => self
                .models
                .default
                .as_ref()?
                .incomplete(&self.inputs.settings.as_ref()?.polish, cx),

            _ => false,
        };
        if incomplete {
            return None;
        }
        let state = self.draft_mut(page)?;
        if !state.submit() {
            return None;
        }
        let generation = state.generation;
        let edit = match page {
            Page::Dictionary => Some(Edit::Dictionary(self.dictionary.as_ref()?.words.clone())),
            Page::Rules => Some(Edit::Rules(self.rules.as_ref()?.change(cx))),
            Page::Recognition => Some(Edit::Asr(self.asr_form.as_ref()?.change(cx))),
            Page::Reading => Some(Edit::Speech(Box::new(
                self.speech_form.as_ref()?.change(cx),
            ))),
            Page::Services => Some(Edit::DefaultModel(Box::new(
                self.models.default.as_ref()?.change(cx),
            ))),
            Page::Polish => Some(Edit::Polish(Box::new(
                self.polish_form.as_ref()?.change(cx),
            ))),
            _ => unreachable!(),
        }?;
        Some(Action::SaveForm(edit, generation, self.form_writes(page)))
    }
    pub(super) fn flush_form(&mut self, cx: &App) {
        if let Some(edit) = self.take_form_edit(cx) {
            let _ = self.bus.try_send(Event::Inputs(edit));
        }
    }
    pub(crate) fn leave_form(&mut self, page: Page) {
        if self.inputs.page == page && matches!(page, Page::Reading | Page::Polish) {
            self.expanded_prompt = None;
        }
        match page {
            Page::About => self.updates.confirming = false,
            Page::Sync => self.sync.leave(),
            Page::Dictionary if self.dictionary.as_ref().is_some_and(|f| f.save.clean()) => {
                self.dictionary = None
            }
            Page::Rules if self.rules.as_ref().is_some_and(|f| f.save.clean()) => self.rules = None,
            Page::Recognition => {
                if let Some(f) = &mut self.asr_form {
                    f.leave();
                    if f.save.clean() {
                        self.asr_form = None;
                    }
                }
            }
            Page::Reading => {
                if let Some(f) = &mut self.speech_form {
                    f.switch_after_save = None;
                    if f.save.clean() {
                        self.speech_form = None;
                    }
                }
            }
            Page::Polish if self.polish_form.as_ref().is_some_and(|f| f.save.clean()) => {
                self.polish_form = None
            }
            Page::Services => {
                self.services.library = Default::default();
                if let Some(f) = &mut self.models.default {
                    f.leave();
                    if f.save.clean() {
                        self.models.default = None;
                    }
                }
            }
            _ => {}
        }
    }
    // Browsing is free. Never silently discard failed edits to keys or prompts.
    pub(super) fn switch_or_confirm(
        &mut self,
        page: Page,
        w: &mut Window,
        cx: &mut Context<Self>,
        switch: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) {
        if self.draft_mut(page).is_some_and(|d| d.clean()) {
            switch(self, w, cx);
            return;
        }
        let message = match self.save_error(page) {
            Some(error) => tr_format!("设置未生效 · {error}", "Settings not applied · {error}"),
            None => tr("配置尚未完成，修改未保存。").to_owned(),
        };
        self.confirm_discard(message, w, cx, move |s, w, cx| {
            if s.inputs.page == page && s.draft_mut(page).is_some_and(|d| !d.clean() && !d.saving())
            {
                switch(s, w, cx);
            }
        });
    }
    pub(super) fn confirm_discard(
        &self,
        message: String,
        w: &mut Window,
        cx: &mut Context<Self>,
        switch: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) {
        let shell = cx.entity().downgrade();
        w.open_alert_dialog(cx, move |dialog, _, _| {
            let shell = shell.clone();
            let switch = switch.clone();
            dialog
                .entrance(gpui_kit::component::dialog::DialogEntrance::None)
                .confirm()
                .title(tr("放弃未保存的修改并切换？"))
                .description(message.clone())
                .ok_variant(ButtonVariant::Danger)
                .ok_text(tr("放弃并切换"))
                .cancel_text(tr("取消"))
                .on_ok(move |_, w, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        switch(s, w, cx);
                        cx.notify();
                    });
                    true
                })
        });
    }
    pub(crate) fn form_saved(
        &mut self,
        page: Page,
        generation: u64,
        result: Result<Settings, String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let error = match result {
            Ok(settings) => {
                // A shared credential may have changed on a different page.
                for other in [Page::Recognition, Page::Reading, Page::Polish] {
                    if page != other && self.draft_mut(other).is_some_and(|d| d.clean()) {
                        self.leave_form(other);
                    }
                }
                self.install_settings(settings);
                None
            }
            Err(error) => Some(error),
        };
        if !self
            .draft_mut(page)
            .is_some_and(|d| d.generation == generation && d.pending > 0)
        {
            cx.notify();
            return;
        }
        let settled = self
            .draft_mut(page)
            .is_some_and(|state| state.finish(error));
        let failed = self.save_error(page).is_some();
        if failed {
            self.services.nav.pending = None;
        }
        if failed
            && page == Page::Services
            && let Some(form) = &mut self.models.default
        {
            form.cancel_forget();
        }
        if self.inputs.page != page
            || (settled && self.draft_mut(page).is_some_and(|d| d.refresh_after_save))
        {
            self.leave_form(page);
        } else if settled || failed {
            if settled {
                let settings = self.inputs.settings.as_ref().unwrap();
                match page {
                    Page::Recognition => {
                        self.asr_form.as_mut().unwrap().saved(&settings.asr, w, cx)
                    }
                    Page::Reading => {
                        self.speech_form
                            .as_mut()
                            .unwrap()
                            .saved(&settings.read, w, cx);
                        self.voice_pickers = None;
                    }
                    Page::Services => {
                        self.models
                            .default
                            .as_mut()
                            .unwrap()
                            .saved(&settings.polish, w, cx)
                    }
                    _ => {}
                }
            }
            match page {
                Page::Recognition => self.resume_asr_switch(w, cx),
                Page::Reading => self.resume_speech_switch(w, cx),
                Page::Services => self.resume_polish_switch(w, cx),
                _ => {}
            }
        }
        if settled
            && self.inputs.page == page
            && let Some(go) = self.services.nav.pending.take()
        {
            go(self, w, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Draft, InputEvent};
    const ENTER: InputEvent = InputEvent::PressEnter {
        secondary: false,
        shift: false,
    };
    #[test]
    fn prompt_newlines_stay_in_the_draft_until_blur() {
        let mut state = Draft::default();
        assert!(!state.should_flush(&InputEvent::Change, true));
        assert!(!state.should_flush(&ENTER, true));
        assert!(state.should_flush(&InputEvent::Blur, true));
        assert!(state.submit());
    }
    #[test]
    fn typing_is_batched_and_enter_then_blur_is_one_write() {
        let mut state = Draft::default();
        assert!(!state.submit());
        for _ in 0..30 {
            assert!(!state.should_flush(&InputEvent::Change, false));
        }
        assert!(state.should_flush(&ENTER, false));
        assert!(state.submit());
        assert!(!state.should_flush(&InputEvent::Blur, false));
        assert!(!state.submit());
        assert!(state.finish(None));
        assert!(state.clean());
    }
    #[test]
    fn only_the_latest_response_can_reset_fields_and_invalid_drafts_survive_navigation() {
        let mut state = Draft::default();
        state.changed();
        assert!(state.submit());
        state.changed();
        assert!(state.submit());
        assert!(!state.finish(Some("old".into())));
        assert!(state.error.is_none());
        state.changed();
        assert!(!state.finish(None));
        assert!(!state.clean());
        assert!(state.submit());
        assert!(!state.finish(Some("invalid".into())));
        assert_eq!(state.error.as_deref(), Some("invalid"));
        assert!(!state.clean());
        state.changed();
        assert!(state.submit());
        assert!(state.finish(None));
        assert!(state.clean());
    }
}
