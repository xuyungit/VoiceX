use super::*;
use crate::asr::{
    AsrPipelineMode as Mode,
    volcengine::{ASYNC, Draft, NOSTREAM, Options, same_destination},
};
use crate::i18n::tr;

pub(super) struct Fields {
    app: Secret,
    access: Secret,
    resource: Entity<InputState>,
    url: Entity<InputState>,
    end: Entity<InputState>,
    force: Entity<InputState>,
    two_pass: bool,
    ddc: bool,
    dictionary: bool,
}
impl Fields {
    pub(super) fn new(p: &Options, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let mut text = |value: String, hint: &'static str| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(value)
                    .placeholder(hint)
            })
        };
        let ms = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
        let fields = Self {
            resource: text(p.resource.clone(), tr("输入资源 ID")),
            url: text(p.url.clone(), "wss://openspeech.bytedance.com/api/v3/…"),
            end: text(ms(p.end), tr("服务默认值")),
            force: text(ms(p.force), tr("服务默认值")),
            app: Secret::new(p.has_app, w, cx),
            access: Secret::new(p.has_access, w, cx),
            two_pass: p.mode == Mode::RealtimeWithFinalPass,
            ddc: p.ddc,
            dictionary: p.dictionary,
        };
        for field in fields.inputs() {
            cx.subscribe_in(field, w, |s, i, event: &InputEvent, w, cx| {
                if s.inputs.page != Page::Recognition {
                    return;
                }
                let Some(form) = &mut s.asr_form else {
                    return;
                };
                if form.service != Service::Volcengine || !form.volc.inputs().contains(&i) {
                    return;
                }
                if matches!(event, InputEvent::Change) {
                    form.invalidate();
                    if *i == form.volc.url {
                        let p = &s.inputs.settings.as_ref().unwrap().asr.volc;
                        form.volc.two_pass = form.volc.mode(cx) == Mode::RealtimeWithFinalPass;
                        form.volc.clear_keys(p, w, cx);
                    }
                }
                s.editor_event(event, false, cx);
            })
            .detach();
        }
        fields
    }
    fn inputs(&self) -> [&Entity<InputState>; 6] {
        [
            &self.app.field,
            &self.access.field,
            &self.resource,
            &self.url,
            &self.end,
            &self.force,
        ]
    }
    pub(super) fn hide_keys(&self, w: &mut Window, cx: &mut App) {
        self.app.hide(w, cx);
        self.access.hide(w, cx);
    }
    pub(super) fn clear_keys(&self, p: &Options, w: &mut Window, cx: &mut Context<Shell>) {
        let same = same_destination(self.url.read(cx).value().trim(), &p.url);
        self.app.reset(same && p.has_app, w, cx);
        self.access.reset(same && p.has_access, w, cx);
    }
    fn mode(&self, cx: &App) -> Mode {
        Mode::volcengine(self.url.read(cx).value().trim(), self.two_pass)
    }
    pub(super) fn draft(&self, cx: &App) -> Draft {
        let text = |state: &Entity<InputState>| state.read(cx).value().to_string();
        Draft {
            app: self.app.draft(cx),
            access: self.access.draft(cx),
            resource: text(&self.resource),
            url: text(&self.url),
            ddc: self.ddc,
            two_pass: self.two_pass,
            end: text(&self.end),
            force: text(&self.force),
            dictionary: self.dictionary,
        }
    }
    pub(super) fn words(&self, locked: bool, cx: &Context<Shell>) -> Div {
        toggle(
            cx,
            tr("此服务使用热词 / 词典"),
            tr("识别时将 Lab 用户词典作为即时热词发送给火山引擎。测试识别不发送用户词典。"),
            self.dictionary,
            locked,
            |f, v| f.volc.dictionary = v,
        )
    }
    pub(super) fn configuration(&self, locked: bool, cx: &Context<Shell>) -> Div {
        let mode = selection(
            "volc-mode",
            locked,
            [
                (tr("实时流式 (bigmodel_async)").into(), Mode::Realtime),
                (tr("实时 + 原生双阶段").into(), Mode::RealtimeWithFinalPass),
                (tr("离线整段模式 (bigmodel_nostream)").into(), Mode::Batch),
            ],
            self.mode(cx),
            |s, m, w, cx| {
                if let Some(f) = &mut s.asr_form {
                    f.invalidate();
                    let v = &mut f.volc;
                    let url = if m.is_batch() { NOSTREAM } else { ASYNC };
                    let same = same_destination(v.url.read(cx).value().trim(), url);
                    v.two_pass = m == Mode::RealtimeWithFinalPass;
                    v.url.update(cx, |field, cx| field.set_value(url, w, cx));
                    if !same {
                        v.clear_keys(&s.inputs.settings.as_ref().unwrap().asr.volc, w, cx);
                    }
                }
            },
            cx,
        );
        let field = |state: &Entity<InputState>| {
            div()
                .w(px(FIELD_WIDTH))
                .child(input(state).disabled(locked))
        };
        let credentials = panel(cx)
            .child(
                setting(
                    cx,
                    "App key",
                    tr("火山引擎语音应用的 App key。已保存的凭证留空不更改。"),
                    false,
                )
                .child(div().w(px(FIELD_WIDTH)).child(self.app.input(
                    "volc-app",
                    SecretKey::VolcApp,
                    locked,
                    cx,
                ))),
            )
            .child(
                setting(
                    cx,
                    "Access key",
                    tr("对应应用的 Access key。仅保存在 Lab 本机库中。"),
                    true,
                )
                .child(div().w(px(FIELD_WIDTH)).child(self.access.input(
                    "volc-access",
                    SecretKey::VolcAccess,
                    locked,
                    cx,
                ))),
            )
            .child(
                setting(
                    cx,
                    "Resource ID",
                    tr("所开通的语音识别服务对应的资源 ID。"),
                    true,
                )
                .child(field(&self.resource)),
            );
        let address = self.url.read(cx).value().to_string();
        let url = field(&self.url).id("volc-endpoint").tooltip(move |w, cx| {
            gpui_kit::component::tooltip::Tooltip::new(address.clone()).build(w, cx)
        });
        let recognition = panel(cx)
            .child(setting(cx, tr("识别模式"),
                tr("实时模式边说边出字。原生双阶段在同一连接修订最终稿。整段模式在录音结束后将音频发往火山引擎。"),
                false).child(mode))
            .child(toggle(cx, tr("启用语义顺滑（DDC）"),
                tr("去除停顿词、语气词和重复词。"), self.ddc, locked, |f,v| f.volc.ddc=v))
            .child(setting(cx, tr("WebSocket 地址"),
                tr("选择模式时自动填入官方地址。改用自定义 wss 地址时需要重新填写凭证。"),
                true).child(url))
            .when(self.mode(cx).is_batch(), |d| {
                d.child(hint(cx, tr("录音结束后会将整段音频发送至火山引擎，需要网络连接。")).py_2())
            });
        let vad = panel(cx)
            .child(
                setting(
                    cx,
                    tr("判停静音时长 (ms)"),
                    tr("连续静音多久后判定一句结束。范围 0 到 5000 毫秒。"),
                    false,
                )
                .child(field(&self.end)),
            )
            .child(
                setting(
                    cx,
                    tr("最短判停语音时长 (ms)"),
                    tr("触发判停所需的最短语音时长。范围 0 到 60000 毫秒。"),
                    true,
                )
                .child(field(&self.force)),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .flex_shrink_0()
            .child(group(tr("API 凭证"), credentials))
            .child(group(tr("语音识别"), recognition))
            .child(group(tr("端点设置"), vad))
    }
}
