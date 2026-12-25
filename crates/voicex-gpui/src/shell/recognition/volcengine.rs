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
    url: String,
    end: Entity<InputState>,
    force: Entity<InputState>,
    two_pass: bool,
    ddc: bool,
    dictionary: bool,
    extended_hotwords: bool,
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
            url: p.url.clone(),
            end: text(ms(p.end), tr("服务默认值")),
            force: text(ms(p.force), tr("服务默认值")),
            app: Secret::new(p.has_app, w, cx),
            access: Secret::new(p.has_access, w, cx),
            two_pass: p.mode == Mode::RealtimeWithFinalPass,
            ddc: p.ddc,
            dictionary: p.dictionary,
            extended_hotwords: p.extended_hotwords,
        };
        for field in fields.inputs() {
            cx.subscribe_in(field, w, |s, i, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && i.read(cx).is_composing() {
                    return;
                }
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
                }
                s.editor_event(event, false, cx);
            })
            .detach();
        }
        fields
    }
    fn inputs(&self) -> [&Entity<InputState>; 5] {
        [
            &self.app.field,
            &self.access.field,
            &self.resource,
            &self.end,
            &self.force,
        ]
    }
    pub(super) fn hide_keys(&self, w: &mut Window, cx: &mut App) {
        self.app.hide(w, cx);
        self.access.hide(w, cx);
    }
    pub(super) fn clear_keys(&self, p: &Options, w: &mut Window, cx: &mut Context<Shell>) {
        let same = same_destination(self.url.trim(), &p.url);
        self.app.reset(same && p.has_app, w, cx);
        self.access.reset(same && p.has_access, w, cx);
    }
    fn mode(&self) -> Mode {
        Mode::volcengine(self.url.trim(), self.two_pass)
    }
    pub(super) fn incomplete(&self, cx: &App) -> bool {
        !self.app.filled(cx)
            || !self.access.filled(cx)
            || self.resource.read(cx).value().trim().is_empty()
    }
    pub(super) fn draft(&self, cx: &App) -> Draft {
        let text = |state: &Entity<InputState>| state.read(cx).value().to_string();
        Draft {
            app: self.app.draft(cx),
            access: self.access.draft(cx),
            resource: text(&self.resource),
            url: self.url.clone(),
            ddc: self.ddc,
            two_pass: self.two_pass,
            end: text(&self.end),
            force: text(&self.force),
            dictionary: self.dictionary,
            extended_hotwords: self.extended_hotwords,
        }
    }
    pub(super) fn words(&self, count: usize, locked: bool, cx: &Context<Shell>) -> Div {
        use asr::volcengine_stream::{STANDARD_HOTWORDS, hotword_limit};
        let mode = self.mode();
        let help = tr("识别时将用户词典作为即时热词发送给火山引擎。测试识别不发送用户词典。");
        let set = |f: &mut Form, v| f.volc.dictionary = v;
        if mode == Mode::Realtime && self.url == ASYNC {
            return dictionary(
                cx,
                help,
                tr("实时单遍按前 100 个 token 使用热词，建议将重要词放在前面。"),
                self.dictionary,
                locked,
                set,
            );
        }
        let words = toggle(
            cx,
            tr("此服务使用热词 / 词典"),
            help,
            self.dictionary,
            locked,
            set,
        );
        if !self.dictionary || count <= STANDARD_HOTWORDS {
            return words;
        }
        let limit = hotword_limit(&self.url, mode, true);
        if limit == STANDARD_HOTWORDS {
            return words;
        }
        let name = tr("发送更多热词");
        let detail = tr_format!(
            "开启后最多发送 {limit} 条，关闭时只发前 {STANDARD_HOTWORDS} 条。",
            "Send up to {limit} entries when on, or the first {STANDARD_HOTWORDS} when off."
        );
        let extra = inputs::setting_status(
            cx,
            name,
            tr("词典较大时可能增加识别等待时间。"),
            inputs::status(cx).child(detail),
        )
        .child(switch(cx, name, self.extended_hotwords, locked, |f, v| {
            f.volc.extended_hotwords = v
        }));
        div().flex().flex_col().child(words).child(extra)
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
            self.mode(),
            |s, m, w, cx| {
                if let Some(f) = &mut s.asr_form {
                    f.invalidate();
                    let v = &mut f.volc;
                    let url = if m.is_batch() { NOSTREAM } else { ASYNC };
                    let same = same_destination(v.url.trim(), url);
                    v.two_pass = m == Mode::RealtimeWithFinalPass;
                    v.url = url.to_owned();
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
                    tr("对应应用的 Access key。仅保存在本机库中。"),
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
        let recognition = panel(cx)
            .child(setting(cx, tr("识别模式"),
                tr("实时模式边说边出字。原生双阶段在同一连接修订最终稿。整段模式在录音结束后将音频发往火山引擎。"),
                false).child(mode))
            .child(toggle(cx, tr("启用语义顺滑（DDC）"),
                tr("去除停顿词、语气词和重复词。"), self.ddc, locked, |f,v| f.volc.ddc=v))
            .when(self.mode().is_batch(), |d| {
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
