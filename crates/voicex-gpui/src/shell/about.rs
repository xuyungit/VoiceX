use super::{
    inputs::{group, hint, line, panel, row_base, section},
    *,
};
use gpui_kit::{Image, ImageFormat, img};
use std::sync::{Arc, LazyLock};

static ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../../../voicex-desktop/icons/128x128@2x.png").to_vec(),
    ))
});

fn built_at() -> String {
    env!("VOICEX_BUILD_TIME")
        .parse::<i64>()
        .ok()
        .filter(|t| *t > 0)
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

impl Shell {
    pub(super) fn about(&self, cx: &App) -> Div {
        let version = env!("CARGO_PKG_VERSION");
        let commit = env!("VOICEX_GIT_COMMIT");
        let profile = match env!("VOICEX_BUILD_PROFILE") {
            "release" => "Release",
            "debug" => "Debug",
            other => other,
        };
        let hero = line()
            .flex_wrap()
            .p_4()
            .bg(cx.theme().group_box)
            .rounded(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(img(ICON.clone()).size(px(46.)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                line()
                                    .justify_start()
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(FontWeight::BOLD)
                                            .child(crate::profile::NAME),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .rounded_full()
                                            .bg(cx.theme().primary.opacity(0.1))
                                            .text_size(px(12.))
                                            .text_color(cx.theme().primary)
                                            .child(format!("v{version}")),
                                    ),
                            )
                            .child(hint(cx, tr("跨平台桌面语音工作台"))),
                    ),
            )
            .child(
                line().children(
                    [
                        ("github", "GitHub", "https://github.com/xuyungit/VoiceX"),
                        (
                            "releases",
                            tr("历史版本"),
                            "https://github.com/xuyungit/VoiceX/releases",
                        ),
                    ]
                    .map(|(id, label, url)| {
                        Button::new(id)
                            .small()
                            .label(label)
                            .on_click(move |_, _, cx| cx.open_url(url))
                    }),
                ),
            );
        let build = panel(cx).children(
            [
                (tr("版本"), version.to_owned()),
                (tr("构建类型"), profile.to_owned()),
                (
                    tr("提交版本"),
                    if commit == "unknown" {
                        "—".to_owned()
                    } else {
                        commit.to_owned()
                    },
                ),
                (tr("构建时间"), built_at()),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (label, value))| {
                row_base(cx, i != 0)
                    .child(label)
                    .child(div().text_color(cx.theme().muted_foreground).child(value))
            }),
        );
        let path = crate::trace::current_file();
        let logs = panel(cx).child(
            row_base(cx, false)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(tr("应用日志"))
                        .child(hint(
                            cx,
                            tr("在文件夹中选中 voicex.log，包含最近的运行记录和错误信息。"),
                        )),
                )
                .child(
                    Button::new("show-log")
                        .label(tr("打开日志文件夹"))
                        .small()
                        .disabled(path.is_none())
                        .on_click(move |_, _, cx| {
                            if let Some(path) = path {
                                cx.reveal_path(path)
                            }
                        }),
                ),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(hero)
            .child(group(tr("软件更新"), self.update_section(cx)))
            .child(group(tr("构建信息"), build))
            .child(group(tr("诊断"), logs))
            .child(
                line()
                    .justify_end()
                    .child(self.button("quit", tr("退出 VoiceX Lab"), || Event::Quit)),
            )
    }
}

use crate::updates::{Action, Failure, Phase, Report};

fn problem(error: Failure) -> &'static str {
    tr(match error {
        Failure::Check => "暂时无法检查更新，请稍后重试。",
        Failure::Download => "下载失败，请重试。",
        Failure::Signature => "签名或版本校验失败，已阻止安装。",
        Failure::Busy => "请先结束当前任务并等待保存完成，再安装更新。",
        Failure::Disk => "无法保存更新包，请检查可用磁盘空间。",
        Failure::Cache => "更新包不可用，请重新下载。",
        Failure::Install => "无法安装更新。请检查安装目录权限，或从历史版本页面手动下载。",
        Failure::Changed => "更新包已变更，请核对后重新下载。",
    })
}

impl Shell {
    pub(crate) fn update_blocked(&self) -> bool {
        self.inputs.blocked()
            || self.pending.is_some()
            || self.general.busy
            || self.sync.active()
            || self.browser.active()
            || self.dictionary.as_ref().is_some_and(|f| !f.save.clean())
            || self.rules.as_ref().is_some_and(|f| !f.save.clean())
            || self.asr_form.as_ref().is_some_and(|f| !f.save.clean())
            || self.speech_form.as_ref().is_some_and(|f| !f.save.clean())
            || self.polish_form.as_ref().is_some_and(|f| !f.save.clean())
    }

    fn update_section(&self, cx: &App) -> Div {
        if !self.updates.enabled {
            return section(cx).child(tr("仅正式发布版本会检查更新。"))
                .when(!crate::profile::DAILY, |d| d.child(hint(cx,tr("设置和历史保存在独立的本机数据库中。可在「历史」设置录音保存，Lab 不连接正式同步服务。"))));
        }
        let state = &self.updates;
        let generation = state.generation;
        let label = match (&state.phase, &state.report) {
            (Phase::Checking, _) => tr("正在检查更新…").to_owned(),
            (_, Report::Unknown) => format!("VoiceX v{}", env!("CARGO_PKG_VERSION")),
            (_, Report::Current) => tr("已是最新版本").to_owned(),
            (_, Report::Waiting(v)) => tr_format!(
                "v{v} 的当前平台安装包尚未发布",
                "v{v} is not available for this platform yet"
            ),
            (_, Report::Available(offer)) => format!("{} v{}", tr("发现新版本"), offer.version()),
        };
        let status = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(label)
            .when_some(state.checked, |d, time| {
                d.child(hint(
                    cx,
                    format!("{} · {}", tr("上次检查"), time.format("%Y-%m-%d %H:%M")),
                ))
            })
            .when_some(state.error, |d, e| {
                d.child(hint(cx, problem(e)).text_color(cx.theme().danger))
            });
        let mut body = panel(cx).child(
            row_base(cx, false).child(status).child(
                self.button("update-check", tr("检查更新"), || {
                    Event::Update(Action::Check)
                })
                .small()
                .disabled(state.phase != Phase::Idle || state.confirming),
            ),
        );

        if let Report::Available(offer) = &state.report {
            let version = offer.version();
            let actions = match state.phase {
                Phase::Preparing => line().child(tr("准备安装…")),
                Phase::Downloading(done, total) => {
                    let size = match total.filter(|t| *t > 0) {
                        Some(total) => format!("{}%", 100 * done / total),
                        None => format!("{:.1} MiB", done as f64 / 1048576.0),
                    };
                    line().child(format!("{} · {size}", tr("正在下载更新")))
                }
                Phase::Checking => line(),
                Phase::Idle if state.confirming => line()
                    .flex_wrap()
                    .child(tr_format!(
                        "现在更新到 v{version} 并重启 VoiceX？",
                        "Update to v{version} and restart VoiceX now?"
                    ))
                    .child(
                        line()
                            .child(
                                self.button("update-cancel", tr("取消"), move || {
                                    Event::Update(Action::Confirm(generation, false))
                                })
                                .small(),
                            )
                            .child(
                                self.button("update-restart", tr("安装并重启"), move || {
                                    Event::Update(Action::Install(generation))
                                })
                                .primary()
                                .small(),
                            ),
                    ),
                Phase::Idle if state.downloaded() => {
                    line().child(hint(cx, tr("更新包已通过签名验证。"))).child(
                        self.button("update-confirm", tr("安装更新"), move || {
                            Event::Update(Action::Confirm(generation, true))
                        })
                        .primary()
                        .small(),
                    )
                }
                Phase::Idle => line().justify_end().child(
                    self.button("update-download", tr("下载更新"), move || {
                        Event::Update(Action::Download(generation))
                    })
                    .primary()
                    .small(),
                ),
            };
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .py_2()
                    .child(actions)
                    .children(
                        offer
                            .releases
                            .iter()
                            .filter(|r| !r.notes.is_empty())
                            .map(|r| {
                                let date = r
                                    .date
                                    .as_ref()
                                    .map(|s| format!(" · {s}"))
                                    .unwrap_or_default();
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!("v{}{date}", r.version)),
                                    )
                                    .child(hint(cx, r.notes.clone()).line_height(px(19.)))
                            }),
                    ),
            );
        }
        let tx = self.bus.clone();
        let settings = self.inputs.settings.as_ref();
        body.child(
            super::inputs::setting(
                cx,
                tr("自动检查更新"),
                tr("每天检查一次，下载和安装前会征求你的确认。"),
                true,
            )
            .child(
                Switch::new("update-auto")
                    .accessibility_label(tr("自动检查更新"))
                    .checked(settings.is_some_and(|s| s.auto_check_updates))
                    .disabled(
                        settings.is_none() || self.inputs.blocked() || self.stage != Stage::Idle,
                    )
                    .on_change(move |on, _, _| {
                        use crate::inputs::{Action, Edit};
                        let _ =
                            tx.try_send(Event::Inputs(Action::Save(Edit::AutoCheckUpdates(*on))));
                    }),
            ),
        )
    }
}
