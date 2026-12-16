use super::inputs::{help, hint, label};
use super::*;
use crate::i18n::tr;
use crate::{
    app_icons::AppIconLookupRequest as Request,
    foreground_app::RecentTargetApp,
    injector::TextInjectionMode,
    inputs::{Action, Edit, same_target},
};
use gpui_kit::{Global, RenderImage, component::checkbox::Checkbox, img};
use std::{cell::RefCell, collections::HashMap, sync::Arc, time::Instant};
use voicex_core::settings::TextInjectionAppOverride as Rule;

struct IconEntry {
    image: Option<Arc<RenderImage>>,
    last_used: Instant,
}
pub(crate) struct AppImages {
    requests: crossbeam_channel::Sender<Request>,
    entries: RefCell<HashMap<String, IconEntry>>,
}
impl Global for AppImages {}
impl AppImages {
    pub fn new(requests: crossbeam_channel::Sender<Request>) -> Self {
        Self {
            requests,
            entries: Default::default(),
        }
    }
    // A newly observed app can supply the path a previous lookup lacked.
    // Revalidate against the bounded disk cache when a page is revisited.
    pub fn invalidate(cx: &mut App) {
        if let Some(cache) = cx.try_global::<Self>() {
            let entries = cache.entries.take();
            for image in entries.into_values().filter_map(|entry| entry.image) {
                cx.drop_image(image, None);
            }
        }
    }
    pub fn insert(images: HashMap<String, Arc<RenderImage>>, cx: &mut App) {
        for (key, image) in images {
            let entries = cx.global_mut::<Self>().entries.get_mut();
            if let Some(entry) = entries.get_mut(&key)
                && let Some(old) = entry.image.replace(image)
            {
                cx.drop_image(old, None);
            }
        }
    }
    fn image(&self, req: &Request, cx: &App) -> Option<Arc<RenderImage>> {
        let mut entries = self.entries.borrow_mut();
        let now = Instant::now();
        if let Some(entry) = entries.get_mut(&req.request_key) {
            entry.last_used = now;
            return entry.image.clone();
        }
        // Include pending and negative lookups in the limit.
        const CAPACITY: usize = 256;
        if entries.len() >= CAPACITY
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            && let Some(old) = entries.remove(&oldest).and_then(|entry| entry.image)
        {
            cx.spawn(async move |cx| cx.update(|cx| cx.drop_image(old, None)))
                .detach();
        }
        entries.insert(
            req.request_key.clone(),
            IconEntry {
                image: None,
                last_used: now,
            },
        );
        let _ = self.requests.send(req.clone());
        None
    }
}
fn request(platform: Option<&str>, key: Option<&str>, name: &str) -> Request {
    Request {
        request_key: format!(
            "{}:{}",
            platform.unwrap_or_default().to_ascii_lowercase(),
            key.unwrap_or(name)
        ),
        app_key: key.map(str::to_owned),
        platform: platform.map(str::to_owned),
        app_name: Some(name.to_owned()),
        bundle_id: None,
        app_user_model_id: None,
        executable_path: None,
    }
}
// Synced records carry the display name, but icons stay on their source device.
fn app_label(name: &str) -> Option<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut words = name.unicode_words();
    let mut first = words.next()?.graphemes(true);
    let initial = first.next()?;
    if !initial.is_ascii() {
        return Some(initial.to_owned());
    }
    let mut label = initial.to_ascii_uppercase();
    if let Some(next) = words
        .next()
        .and_then(|word| word.graphemes(true).next())
        .or_else(|| first.next())
        .filter(|s| s.is_ascii())
    {
        label.push_str(&next.to_ascii_uppercase());
    }
    Some(label)
}

fn icon(req: Request, size: f32, cx: &App) -> Div {
    let frame = div()
        .size(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center();
    match cx
        .try_global::<AppImages>()
        .and_then(|cache| cache.image(&req, cx))
    {
        Some(image) => frame.child(img(image).size(px(size))),
        None if let Some(label) = req.app_name.as_deref().and_then(app_label) => frame
            .rounded(px(size * 0.25))
            .bg(cx.theme().primary.opacity(0.12))
            .text_color(cx.theme().primary)
            .text_size(px(size
                * if label.is_ascii() && label.len() == 2 {
                    0.46
                } else {
                    0.62
                }))
            .line_height(px(size))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label),
        None => frame.child(
            Icon::default()
                .data(icons::APP_WINDOW)
                .with_size(px(size * 0.85))
                .text_color(cx.theme().muted_foreground),
        ),
    }
}
pub(super) fn edit_icon(entry: &crate::post_edit::records::ListedRecord, cx: &App) -> Div {
    icon(
        request(
            entry.target_app_platform.as_deref(),
            entry.target_app_key.as_deref(),
            entry.record.app_name.as_deref().unwrap_or_default(),
        ),
        16.,
        cx,
    )
}
pub(super) fn history_icon(r: &HistoryRecord, cx: &App) -> Div {
    icon(
        request(
            r.target_app_platform.as_deref(),
            r.target_app_key.as_deref(),
            r.target_app_name.as_deref().unwrap_or_default(),
        ),
        16.,
        cx,
    )
}
pub(super) fn usage_icon(a: &voicex_core::storage::AppUsageStat, cx: &App) -> Div {
    icon(
        request(Some(&a.platform), Some(&a.app_key), &a.app_name),
        18.,
        cx,
    )
}

struct Row<'a> {
    rule: Rule,
    recent: Option<&'a RecentTargetApp>,
}
impl Row<'_> {
    fn request(&self) -> Request {
        let rule = &self.rule;
        let field = |kind: &str| (rule.match_kind == kind).then(|| rule.match_value.clone());
        let bundle = self
            .recent
            .and_then(|a| a.bundle_id.clone())
            .or_else(|| field("bundle_id"));
        let process = self
            .recent
            .and_then(|a| a.process_name.clone())
            .or_else(|| field("process_name"));
        let mut req = request(
            Some(&rule.platform),
            bundle.as_deref().or(process.as_deref()),
            &rule.app_name,
        );
        req.bundle_id = bundle;
        req.executable_path = self
            .recent
            .and_then(|a| a.executable_path.clone())
            .or_else(|| field("executable_path"));
        req.app_user_model_id = self
            .recent
            .and_then(|a| a.app_user_model_id.clone())
            .or_else(|| field("app_user_model_id"));
        req.request_key = format!(
            "rule:{}:{}:{}",
            rule.platform, rule.match_kind, rule.match_value
        );
        req
    }
}
fn rows<'a>(recent: &'a [RecentTargetApp], saved: &[Rule]) -> Vec<Row<'a>> {
    let mut rows = vec![];
    for app in recent {
        let mut rule = Rule {
            platform: app.platform.clone(),
            app_name: app.app_name.clone(),
            match_kind: app.match_kind.clone(),
            match_value: app.match_value.clone(),
            mode: String::new(),
            skip_clipboard_restore: false,
        };
        if let Some(saved) = saved.iter().find(|r| same_target(&rule, r)) {
            rule.mode = saved.mode.clone();
            rule.skip_clipboard_restore = saved.skip_clipboard_restore;
        }
        rows.push(Row {
            rule,
            recent: Some(app),
        });
    }
    let mut extra: Vec<_> = saved
        .iter()
        .filter(|r| !rows.iter().any(|a| same_target(&a.rule, r)))
        .collect();
    extra.sort_by_key(|a| &a.app_name);
    rows.extend(extra.into_iter().map(|r| Row {
        rule: r.clone(),
        recent: None,
    }));
    rows.sort_by_key(|a| a.rule.mode.is_empty());
    rows
}
impl Shell {
    pub(super) fn app_overrides(&self, locked: bool, cx: &App) -> Div {
        let prefs = self.inputs.settings.as_ref().unwrap();
        let mut body = div()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(cx.theme().sidebar_border)
            .py(px(10.))
            .gap(px(6.))
            .child(label(
                cx,
                tr("按应用覆盖"),
                tr("已单独设置的应用会固定在前面；最近使用的应用最多显示 5 个。"),
            ));
        let rows = rows(&self.recent_apps, &prefs.overrides);
        if rows.is_empty() {
            return body
                .child(hint(cx, tr("还没有可单独设置的应用")))
                .child(hint(
                    cx,
                    tr("去目标应用里触发一次语音输入，再回到这里选择它的注入方式。"),
                ));
        }
        let paste = tr("剪贴板粘贴");
        let typing = tr("模拟键入");
        let current = if prefs.injection == TextInjectionMode::Typing {
            typing
        } else {
            paste
        };
        let mut group = None;
        for row in rows {
            let unconfigured = row.rule.mode.is_empty();
            let first = group != Some(unconfigured);
            if first {
                group = Some(unconfigured);
                body = body.child(
                    hint(
                        cx,
                        if unconfigured {
                            tr("最近使用")
                        } else {
                            tr("已单独设置")
                        },
                    )
                    .pt(px(5.)),
                );
            }
            let req = row.request();
            let rule = row.rule;
            let options = [
                ("", tr_format!("默认（{current}）", "Default ({current})")),
                ("pasteboard", paste.into()),
                ("typing", typing.into()),
            ]
            .into_iter()
            .map(|(mode, name)| {
                (
                    name,
                    rule.mode == mode,
                    Edit::Override(Rule {
                        mode: mode.into(),
                        ..rule.clone()
                    }),
                )
            })
            .collect();
            let kind = match rule.match_kind.as_str() {
                "bundle_id" => "Bundle ID",
                "process_name" => tr("进程名"),
                "app_user_model_id" => tr("Windows 应用 ID"),
                _ => tr("路径"),
            };
            let seen = row
                .recent
                .and_then(|a| chrono::DateTime::parse_from_rfc3339(&a.last_seen_at).ok())
                .map(|at| {
                    at.with_timezone(&chrono::Local)
                        .format("%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| tr("已保存的覆盖").into());
            let mut details = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(div().truncate().child(rule.app_name.clone()))
                .child(hint(cx, format!("{kind} · {}  ·  {seen}", rule.match_value)).truncate());
            if rule.mode == "pasteboard" {
                let tx = self.bus.clone();
                let title = tr("粘贴后不恢复剪贴板");
                details = details.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            Checkbox::new("retain")
                                .checked(rule.skip_clipboard_restore)
                                .label(title)
                                .disabled(locked)
                                .on_click(move |checked, _, _| {
                                    let _ = tx.try_send(Event::Inputs(Action::Save(
                                        Edit::Override(Rule {
                                            skip_clipboard_restore: *checked,
                                            ..rule.clone()
                                        }),
                                    )));
                                }),
                        )
                        .child(help(
                            cx,
                            title,
                            tr("开启后剪贴板将保留本次输入的内容，不再恢复粘贴前的内容。"),
                        )),
                );
            }
            body = body.child(
                div()
                    .id(gpui_kit::SharedString::from(req.request_key.clone()))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .py(px(7.))
                    .when(!first, |d| {
                        d.border_t_1().border_color(cx.theme().sidebar_border)
                    })
                    .child(icon(req, 30., cx))
                    .child(details)
                    .child(self.picker(
                        "override",
                        210.,
                        gpui_kit::Anchor::BottomRight,
                        locked,
                        options,
                        cx,
                    )),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foreground_app::ForegroundAppInfo;

    #[test]
    fn missing_icons_use_compact_display_names() {
        for (name, expected) in [
            ("ChatGPT", "CH"),
            ("Microsoft Edge", "ME"),
            ("微信", "微"),
            ("X", "X"),
        ] {
            assert_eq!(app_label(name).as_deref(), Some(expected));
        }
        assert_eq!(app_label("  "), None);
    }

    #[test]
    fn configured_apps_are_pinned_once_and_keep_identity_hints() {
        let app = ForegroundAppInfo {
            platform: "macOS".into(),
            display_name: Some("Editor".into()),
            process_name: Some("Editor".into()),
            bundle_id: Some("org.example.Edit".into()),
            executable_path: None,
            process_id: 2,
            app_user_model_id: None,
            is_self: false,
        };
        let mut other = app.clone();
        other.bundle_id = Some("org.example.Second".into());
        let recent = [
            other.to_recent_target_app().unwrap(),
            app.to_recent_target_app().unwrap(),
        ];
        let pinned = Rule {
            platform: "macos".into(),
            app_name: "Editor".into(),
            match_kind: "bundle_id".into(),
            match_value: "org.example.edit".into(),
            mode: "typing".into(),
            skip_clipboard_restore: false,
        };
        let win = Rule {
            platform: "windows".into(),
            match_kind: "app_user_model_id".into(),
            match_value: "example_abc!app".into(),
            ..pinned.clone()
        };
        let visible = rows(&recent, &[pinned.clone(), win]);
        assert_eq!(visible.len(), 3);
        assert_eq!(visible[0].rule.mode, pinned.mode);
        assert_eq!(visible[0].request().bundle_id, app.bundle_id);
        assert_eq!(
            visible[1].request().app_user_model_id.as_deref(),
            Some("example_abc!app")
        );
        assert!(visible[2].rule.mode.is_empty());
    }
}
