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
        div().flex().flex_col().gap(px(24.))
            .child(hero)
            .child(group(tr("软件更新"),section(cx)
                .child(tr("仅正式发布版本会检查更新。"))
                .when(!crate::profile::DAILY, |d| d.child(hint(cx,tr("设置和历史保存在独立的本机数据库中。可在「历史」设置录音保存，Lab 不连接正式同步服务。"))))))
            .child(group(tr("构建信息"), build))
            .child(group(tr("诊断"),logs))
            .child(line().justify_end().child(self.button("quit",tr("退出 VoiceX Lab"),|| Event::Quit)))
    }
}
