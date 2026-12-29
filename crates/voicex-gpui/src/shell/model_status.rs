//! Shared ASR and TTS download state and progress.
use super::*;
use crate::asr::model_manager::{ModelStatus, Phase};
use crate::i18n::tr;

pub(super) fn active(m: &ModelStatus) -> bool {
    matches!(
        m.phase,
        Phase::Downloading | Phase::Pausing | Phase::Verifying | Phase::WaitingForIdle
    )
}
pub(super) fn bytes(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2} GB", n as f64 / 1e9)
    } else {
        format!("{:.1} MB", n as f64 / 1e6)
    }
}
pub(super) fn message(reason: &str) -> &str {
    match reason {
        "insufficient_space" => tr("磁盘空间不足，请清理空间后重试。"),
        "model_in_use" => tr("模型正在使用，请稍后重试。"),
        "model_corrupt" => tr(crate::asr::x_asr::CORRUPT_MESSAGE),
        "staged_model_corrupt" => tr("下载的模型文件校验失败，请重新下载。"),
        "download_in_progress" => tr("已有模型正在下载，请先暂停或等待下载完成。"),
        "bundled_engine_missing" => tr("未找到内置引擎，请检查应用是否完整。"),
        "model_not_installed" => tr("模型尚未安装，请先下载。"),
        _ => reason,
    }
}

pub(super) fn model_details(m: &ModelStatus, bundled: bool, cx: &App) -> Div {
    let mut details = inputs::status(cx);
    let phase = match m.phase {
        _ if bundled => tr("已安装（开发版只读模型）"),
        Phase::Ready => tr("已安装"),
        Phase::Missing => tr("未下载"),
        Phase::Downloading => tr("正在下载"),
        Phase::Pausing => tr("正在暂停"),
        Phase::Paused => tr("已暂停，可继续下载"),
        Phase::Verifying => tr("正在校验已下载文件"),
        Phase::WaitingForIdle => tr("文件已就绪，等待应用空闲"),
        Phase::Error if m.error.as_deref() == Some("model_corrupt") => tr("文件损坏"),
        Phase::Error => tr("下载或文件检查失败"),
    };
    let mut size = tr_format!("下载 {}", "Download {}", bytes(m.download_bytes));
    if m.disk_bytes > 0 {
        size.push_str(&tr_format!(
            " · 已占用 {}（含缓存和未完成下载）",
            " · {} used including cache and partial downloads",
            bytes(m.disk_bytes)
        ));
    }
    details = details.child(phase).child(size);
    if let Some(error) = &m.error {
        details = details.child(div().text_color(cx.theme().danger).child(
            if m.id == crate::tts::neutts::RUNTIME && error == "model_corrupt" {
                tr("下载的模型文件校验失败，请重新下载。").to_owned()
            } else {
                message(error).to_owned()
            },
        ));
    }

    details
}

pub(super) fn progress(m: &ModelStatus, cx: &App) -> Div {
    let ratio = if m.download_bytes == 0 {
        0.
    } else {
        (m.downloaded_bytes as f32 / m.download_bytes as f32).min(1.)
    };
    let mut numbers = inputs::line()
        .text_size(px(11.))
        .text_color(cx.theme().muted_foreground)
        .child(format!(
            "{} / {}",
            bytes(m.downloaded_bytes),
            bytes(m.download_bytes)
        ));
    if m.speed_bytes_per_second > 0 {
        numbers = numbers.child(format!("{}/s", bytes(m.speed_bytes_per_second)));
    }
    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(4.))
        .child(
            div()
                .w_full()
                .h(px(6.))
                .rounded_full()
                .bg(cx.theme().border)
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(gpui_kit::relative(ratio))
                        .bg(cx.theme().primary),
                ),
        )
        .child(numbers)
}
