use super::*;
use asr::{
    coli_client::{ColiAsrStatus, probe_coli_status},
    providers::Profile,
};

#[derive(Default)]
pub(super) struct Detection {
    status: Option<ColiAsrStatus>,
    pending: Option<Task<()>>,
}

impl Form {
    pub(super) fn check_coli_draft(&mut self, delay: bool, cx: &mut Context<Shell>) {
        if let Some(fields) = &self.other
            && fields.profile.engine == Engine::Coli
        {
            self.coli.check(&fields.draft(cx), delay, cx);
        }
    }
}
impl Detection {
    pub(super) fn new(p: &Preferences, cx: &mut Context<Shell>) -> Self {
        let mut state = Self::default();
        state.check(providers::profile(p, Engine::Coli), false, cx);
        state
    }

    fn check(&mut self, p: &Profile, delay: bool, cx: &mut Context<Shell>) {
        let command = p.values["coli_command_path"].clone();
        let model = p.values["coli_sensevoice_model_path"].clone();
        let bg = cx.background_executor().clone();
        self.status = None;
        // Replacing the task cancels the previous result, even during a path edit.
        self.pending = Some(cx.spawn(async move |shell, cx| {
            if delay {
                bg.timer(std::time::Duration::from_millis(350)).await;
            }
            let status = bg
                .spawn(async move { probe_coli_status(Some(&command), Some(&model)) })
                .await;
            let _ = shell.update(cx, |s, cx| {
                if let Some(f) = &mut s.asr_form {
                    f.coli.status = Some(status);
                    f.coli.pending = None;
                    cx.notify();
                }
            });
        }));
    }
    pub(super) fn item(&self, service: Service, current: Service) -> (String, Service, bool) {
        let mut label = service.label().to_owned();
        if service == Service::Provider(Engine::Coli)
            && !self.status.as_ref().is_some_and(|s| s.available)
        {
            label.push_str(" - ");
            label.push_str(if self.status.is_none() {
                tr("检查中…")
            } else {
                tr("不可用")
            });
            return (label, service, current == service);
        }
        (label, service, true)
    }
    pub(super) fn panel(&self, cx: &Context<Shell>) -> Div {
        let body = panel(cx).child(
            line().child(tr("本机检测")).child(
                Button::new("coli-refresh")
                    .small()
                    .ghost()
                    .label(tr("刷新"))
                    .disabled(self.pending.is_some())
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(f) = &mut s.asr_form {
                            f.check_coli_draft(false, cx);
                            cx.notify();
                        }
                    })),
            ),
        );
        let Some(status) = &self.status else {
            return body.child(hint(cx, tr("检查中…")).py_2());
        };
        let mut body = body;
        if !status.available {
            let message = if status.resolved_path.is_none() {
                tr("未找到 coli。请安装 @marswave/coli 或指定可执行文件路径。")
            } else {
                tr("无法运行 coli，请检查可执行文件路径及 Node.js 环境。")
            };
            body = body.child(hint(cx, message).text_color(cx.theme().danger).py_2());
        }
        for (label, path) in [
            ("coli", status.resolved_path.as_deref()),
            (tr("模型目录"), status.models_dir.as_deref()),
        ] {
            if let Some(path) = path {
                body = body.child(hint(cx, format!("{label} · {path}")).py_1());
            }
        }
        let mut items = div().flex().flex_wrap().gap_3().py_2();
        for (name, installed) in [
            ("SenseVoice", status.sensevoice_installed),
            ("Whisper", status.whisper_installed),
            ("Silero VAD", status.vad_installed),
            ("FFmpeg", status.ffmpeg_available),
        ] {
            let state = if installed {
                tr("已安装")
            } else {
                tr("未检测到")
            };
            items = items.child(hint(cx, format!("{name} · {state}")));
        }
        body.child(items)
    }
}
