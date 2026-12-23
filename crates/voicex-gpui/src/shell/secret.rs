//! A saved credential is fetched only on an explicit eye click. It is never
//! part of a settings snapshot, and viewing it is not a form edit.
use super::*;
use crate::i18n::tr;
use crate::inputs::{Action, SecretKey};
use gpui_kit::{
    Entity, Task,
    component::{
        IconName, WindowExt,
        input::{InputEvent, InputState},
        notification::Notification,
    },
};

pub(super) fn mask_button(id: &'static str, masked: bool) -> Button {
    Button::new(id)
        .icon(if masked {
            IconName::Eye
        } else {
            IconName::EyeOff
        })
        .accessibility_label(if masked {
            tr("显示密钥")
        } else {
            tr("隐藏密钥")
        })
        .xsmall()
        .text()
        .tab_stop(false)
}

#[derive(Clone)]
pub(super) struct Secret {
    pub field: Entity<InputState>,
    state: Entity<Visibility>,
}
struct Visibility {
    saved: bool,
    viewing: bool,
    confirm_clear: bool,
    pending: Option<Task<()>>,
}
fn hint(saved: bool) -> &'static str {
    if saved {
        "••••••••••••••••"
    } else {
        tr("输入 API Key")
    }
}
impl Secret {
    pub fn new(saved: bool, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let field = cx.new(|cx| InputState::new(w, cx).masked(true).placeholder(hint(saved)));
        let state = cx.new(|cx: &mut Context<Visibility>| {
            cx.subscribe(&field, |state, _, e: &InputEvent, _| {
                if matches!(e, InputEvent::Change) {
                    state.pending = None;
                    state.viewing = false;
                    state.confirm_clear = false;
                }
            })
            .detach();
            Visibility {
                saved,
                viewing: false,
                confirm_clear: false,
                pending: None,
            }
        });
        let visibility = state.downgrade();
        cx.subscribe_in(&field, w, move |_, field, e: &InputEvent, w, cx| {
            if matches!(e, InputEvent::Blur)
                && let Some(state) = visibility.upgrade()
            {
                Self {
                    field: field.clone(),
                    state,
                }
                .hide(w, cx);
                cx.notify();
            }
        })
        .detach();
        Self { field, state }
    }
    pub fn filled(&self, cx: &App) -> bool {
        self.state.read(cx).saved || !self.field.read(cx).value().trim().is_empty()
    }
    pub fn draft(&self, cx: &App) -> String {
        if self.state.read(cx).viewing {
            String::new()
        } else {
            self.field.read(cx).value().to_string()
        }
    }
    pub fn reset(&self, saved: bool, w: &mut Window, cx: &mut App) {
        self.state.update(cx, |state, _| {
            state.pending = None;
            state.saved = saved;
            state.viewing = false;
            state.confirm_clear = false;
        });
        self.field.update(cx, |field, cx| {
            field.set_value("", w, cx);
            field.set_masked(true, w, cx);
            field.set_placeholder(hint(saved), w, cx);
        });
    }
    pub fn hide(&self, w: &mut Window, cx: &mut App) {
        let state = self.state.read(cx);
        if state.viewing {
            self.reset(state.saved, w, cx);
        } else {
            self.state.update(cx, |state, _| {
                state.pending = None;
                state.confirm_clear = false;
            });
            self.field
                .update(cx, |field, cx| field.set_masked(true, w, cx));
        }
    }

    pub fn input(
        &self,
        id: &'static str,
        key: SecretKey,
        disabled: bool,
        cx: &Context<Shell>,
    ) -> Div {
        let clear_key = key.clone();
        let secret = self.clone();
        let masked = self.field.read(cx).presentation().is_masked();
        let button = mask_button(id, masked)
            .disabled(disabled || self.state.read(cx).pending.is_some())
            .on_click(cx.listener(move |shell, _, w, cx| {
                if !secret.field.read(cx).presentation().is_masked() {
                    secret.hide(w, cx);
                } else if !secret.state.read(cx).saved || !secret.field.read(cx).value().is_empty()
                {
                    secret.field.update(cx, |f, cx| {
                        f.set_masked(false, w, cx);
                        f.focus(w, cx);
                    });
                } else {
                    secret.reveal(key.clone(), &shell.bus, w, cx);
                }
                cx.notify();
            }));
        let field = inputs::input(&self.field).disabled(disabled).suffix(button);
        let state = self.state.read(cx);
        let mut row = inputs::line()
            .w_full()
            .gap(px(6.))
            .child(div().flex_1().min_w_0().child(field));
        if state.saved && !matches!(clear_key, SecretKey::Llm(..)) {
            let confirm = state.confirm_clear;
            let state = self.state.clone();
            let shared = clear_key.shared_deepseek();
            let label = if confirm && shared {
                tr("清除共享密钥")
            } else if confirm {
                tr("确认清除")
            } else {
                tr("清除密钥")
            };
            let mut remove = Button::new(format!("clear-{id}"))
                .small()
                .ghost()
                .label(label)
                .disabled(disabled || !self.draft(cx).is_empty())
                .on_click(cx.listener(move |s, _, w, cx| {
                    if !s.allow_key_clear() {
                        w.push_notification(
                            Notification::error(tr_format!(
                                "请先保存当前设置或修正错误",
                                "Save changes or fix errors first."
                            )),
                            cx,
                        );
                        return;
                    }
                    let confirmed = state.update(cx, |state, _| {
                        let previous = state.confirm_clear;
                        state.confirm_clear = !previous;
                        previous
                    });
                    if confirmed {
                        s.clear_speech_key(clear_key.clone(), cx);
                    }
                    cx.notify();
                }));
            if confirm {
                remove = remove.danger();
                if shared {
                    remove = remove.tooltip(tr_format!(
                        "同时清除语音识别、朗读和大语言模型共用的 DeepSeek 密钥。",
                        "Clears the DeepSeek key shared by ASR, reading and language models."
                    ));
                }
            }
            if confirm {
                row = inputs::line().w_full().gap(px(6.));
            }
            row = row.child(remove);
            if confirm {
                let state = self.state.clone();
                row = row.child(
                    Button::new(format!("cancel-clear-{id}"))
                        .small()
                        .ghost()
                        .label(tr("取消"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            state.update(cx, |s, _| s.confirm_clear = false);
                            cx.notify();
                        })),
                );
            }
        }
        row
    }

    fn reveal(&self, key: SecretKey, bus: &Bus, w: &mut Window, cx: &mut Context<Shell>) {
        let (reply, rx) = tokio::sync::oneshot::channel();
        let _ = bus.try_send(Event::Inputs(Action::Reveal(key, reply)));
        let editor = self.field.clone();
        let state = self.state.downgrade();
        // Changing the address, switching nodes or typing drops the pending
        // task before an older reply can reach the editor.
        let task = cx.spawn_in(w, async move |shell, cx| {
            let result = rx.await.ok().flatten();
            let _ = cx.update(|w, cx| {
                let Some(state) = state.upgrade() else { return };
                state.update(cx, |s, _| {
                    s.pending = None;
                    s.viewing = result.is_some();
                });
                if let Some(value) = result {
                    editor.update(cx, |f, cx| {
                        f.set_value(value, w, cx);
                        f.set_masked(false, w, cx);
                        f.focus(w, cx);
                        f.select_all(w, cx);
                    });
                } else {
                    w.push_notification(
                        Notification::error(tr("无法读取已保存的密钥，请重新打开设置。")),
                        cx,
                    );
                }
                let _ = shell.update(cx, |_, cx| cx.notify());
            });
        });
        self.state.update(cx, |s, _| s.pending = Some(task));
    }
}

impl Shell {
    pub(crate) fn hide_keys(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.sync.hide(w, cx);
        if let Some(f) = &self.asr_form {
            f.hide_keys(w, cx);
        }
        if let Some(f) = &self.speech_form {
            f.key.hide(w, cx);
        }
        if let Some(f) = &self.polish_form {
            f.hide_keys(w, cx);
        }
        cx.notify();
    }
}
