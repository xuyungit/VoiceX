use super::inputs::{FIELD_WIDTH, group_title, hint, input, line, panel, row_base, setting};
use super::*;
use crate::sync::{self, Action, Outcome};
use gpui_kit::{Entity, component::input::InputState};
use voicex_core::sync_v2::{
    engine::{DeviceInviteResult, SyncV2StatusSnapshot},
    knowledge,
};
use voicex_sync_protocol::SyncDomain;

type Field = Entity<InputState>;
struct Form {
    server: Field,
    pairing: Field,
    invite: Field,
    name: Field,
    recovery: Field,
    setup: bool,
    advanced: bool,
    history: bool,
    edits: bool,
}

impl Form {
    fn new(w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let mut field = |placeholder: &'static str, secret: bool| {
            let field = cx.new(|cx| {
                InputState::new(w, cx)
                    .masked(secret)
                    .placeholder(tr(placeholder))
            });
            if secret {
                cx.subscribe_in(
                    &field,
                    w,
                    |_, field, event: &gpui_kit::component::input::InputEvent, w, cx| {
                        if matches!(event, gpui_kit::component::input::InputEvent::Blur) {
                            field.update(cx, |input, cx| input.set_masked(true, w, cx));
                            cx.notify();
                        }
                    },
                )
                .detach();
            }
            field
        };
        Self {
            server: field(
                if crate::profile::DAILY {
                    "https://sync.example.com"
                } else {
                    "http://127.0.0.1:8787"
                },
                false,
            ),
            pairing: field("VXP2-XXXX-XXXX-XXXX-XXXX", true),
            invite: field("粘贴来自其他设备的 VXSYNC2-... 同步码", true),
            name: field("例如：MacBook Pro", false),
            recovery: field("粘贴已备份的 VXK2-...", true),
            setup: false,
            advanced: false,
            history: true,
            edits: false,
        }
    }
    fn pair(&self, cx: &App) -> Action {
        let value = |field: &Field| field.read(cx).value().trim().to_owned();
        Action::Pair {
            setup: self.setup.then(|| {
                (
                    value(&self.server),
                    if self.advanced {
                        value(&self.recovery)
                    } else {
                        String::new()
                    },
                )
            }),
            code: value(if self.setup {
                &self.pairing
            } else {
                &self.invite
            }),
            name: value(&self.name),
            history: self.history,
            edits: self.history && self.edits,
        }
    }
}

#[derive(Default)]
pub(super) struct Panel {
    form: Option<Form>,
    status: Option<SyncV2StatusSnapshot>,
    knowledge: Option<knowledge::Status>,
    busy: bool,
    syncing: bool,
    pub(super) background_error: Option<String>,
    hide_reply: bool,
    error: Option<String>,
    note: Option<String>,
    invite: Option<DeviceInviteResult>,
    key: Option<String>,
    removing: Option<String>,
}

impl Panel {
    pub(super) fn active(&self) -> bool {
        self.busy || self.syncing
    }
    pub(super) fn hide(&mut self, w: &mut Window, cx: &mut Context<Shell>) {
        self.hide_reply = self.busy;
        self.key = None;
        self.invite = None;
        if let Some(f) = &self.form {
            for field in [&f.pairing, &f.invite, &f.recovery] {
                field.update(cx, |input, cx| input.set_masked(true, w, cx));
            }
        }
    }
    pub(super) fn leave(&mut self) {
        *self = Self {
            busy: self.busy,
            syncing: self.syncing,
            background_error: self.background_error.take(),
            hide_reply: self.busy,
            ..Default::default()
        };
    }
    fn connected(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.configured && !matches!(s.status.as_str(), "revoked" | "disabled"))
    }
}

fn title(cx: &App, name: &'static str, help: &'static str) -> Div {
    line()
        .justify_start()
        .gap(px(6.))
        .child(tr(name))
        .child(inputs::help(cx, name, tr(help)))
}
fn time(value: Option<&str>) -> String {
    value
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}
fn problem(s: &str) -> String {
    match s {
        sync::LOOPBACK_ONLY => {
            tr("Lab 仅允许连接本机测试服务，请填写 http://127.0.0.1:端口").into()
        }
        "Missing sync details" => tr("请填写设备名称和配对信息").into(),
        _ => s.to_owned(),
    }
}

impl Shell {
    pub(crate) fn sync_mode(&mut self, mode: usize, cx: &mut Context<Self>) {
        if !self.sync.busy
            && let Some(form) = self.sync.form.as_mut()
        {
            form.setup = mode == 1;
            self.sync.error = None;
            cx.notify()
        }
    }
    pub(crate) fn start_sync(
        &mut self,
        action: Action,
        cx: &mut Context<Self>,
    ) -> Option<sync::Request> {
        if self.inputs.page != Page::Sync || self.sync.busy {
            return None;
        }
        self.sync.busy = true;
        self.sync.hide_reply = false;
        self.sync.error = None;
        self.sync.note = None;
        self.sync.removing = None;
        cx.notify();
        Some(sync::Request {
            space: self.sync.status.as_ref().and_then(|s| s.space_id.clone()),
            action,
        })
    }

    pub(crate) fn sync_started(&mut self, cx: &mut Context<Self>) {
        self.sync.syncing = true;
        if self.inputs.page == Page::Sync {
            cx.notify();
        }
    }

    pub(crate) fn sync_update(
        &mut self,
        reply: Result<Box<sync::Reply>, String>,
        cx: &mut Context<Self>,
    ) {
        self.sync.syncing = false;
        self.sync.background_error = match &reply {
            Err(e) => Some(problem(e)),
            Ok(r) => r
                .sync_error
                .as_ref()
                .or(r.result.as_ref().err())
                .map(|e| problem(e))
                .or_else(|| (r.status.status == "revoked").then(|| tr("凭证已吊销").to_owned())),
        };
        cx.notify();
        if self.inputs.page != Page::Sync || self.sync.busy {
            return;
        }
        match reply {
            Ok(r) => {
                let p = &mut self.sync;
                p.status = Some(r.status);
                p.knowledge = Some(r.knowledge);
                p.error = r.sync_error.or(r.result.err()).map(|s| problem(&s));
                if !p.connected() {
                    p.invite = None;
                    p.key = None;
                    p.removing = None;
                }
                if p.error.is_some() {
                    p.note = None;
                }
            }
            Err(e) => self.sync.error = Some(problem(&e)),
        }
        cx.notify();
    }

    pub(crate) fn sync_done(
        &mut self,
        reply: Result<Box<sync::Reply>, String>,
        cx: &mut Context<Self>,
    ) {
        let p = &mut self.sync;
        p.busy = false;
        if let Ok(r) = &reply
            && matches!(
                r.result,
                Ok(Outcome::Synced
                    | Outcome::Paired(_)
                    | Outcome::Disconnected
                    | Outcome::Imported(_))
            )
        {
            p.background_error = r.sync_error.as_deref().map(problem);
            cx.notify();
        }
        if self.inputs.page != Page::Sync {
            return;
        }
        cx.notify();
        let reply = match reply {
            Ok(r) => r,
            Err(e) => {
                p.error = Some(problem(&e));
                return;
            }
        };
        let show_secrets = !p.hide_reply;
        if p.status.as_ref().and_then(|s| s.space_id.as_ref()) != reply.status.space_id.as_ref() {
            p.leave();
        }
        p.knowledge = Some(reply.knowledge);
        p.status = Some(reply.status);
        if !p.connected() {
            p.invite = None;
            p.key = None;
        }
        p.note = match reply.result {
            Err(e) => {
                p.error = Some(problem(&e));
                None
            }
            Ok(Outcome::Paired(key)) => {
                p.form = None;
                if show_secrets {
                    p.key = key;
                }
                Some(tr("已配对").into())
            }
            Ok(Outcome::Key(key)) => {
                if show_secrets {
                    p.key = Some(key);
                }
                None
            }
            Ok(Outcome::Invite(invite)) => {
                if show_secrets {
                    p.invite = Some(invite);
                }
                None
            }
            Ok(Outcome::Imported(n)) => Some(tr_format!(
                "已加入待发队列的修改稿共 {n} 条",
                "Queued {n} existing edits"
            )),
            Ok(Outcome::Synced) => Some(tr("同步完成").into()),
            Ok(Outcome::Removed) => Some(tr("设备已移除").into()),
            Ok(Outcome::Disconnected) => Some(tr("已断开同步").into()),
            Ok(Outcome::Loaded) => None,
        };
        if let Some(error) = reply.sync_error {
            p.note = None;
            p.error = Some(problem(&error));
        }
    }

    fn sync_action(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        name: &'static str,
        action: Action,
        locked: bool,
    ) -> Button {
        self.button(id, tr(name), move || Event::Sync(action.clone()))
            .disabled(locked)
    }

    fn sync_scope(&self, body: Div, locked: bool, cx: &Context<Self>) -> Div {
        let (history, edits) = if let Some(f) = &self.sync.form {
            (f.history, f.edits)
        } else {
            self.sync
                .status
                .as_ref()
                .map(|s| (s.scope_history, s.scope_edits))
                .unwrap_or_default()
        };
        let mut body = body;
        for (id, name, help, checked, is_edits) in [
            (
                "sync-history",
                "同时同步听写历史",
                "关闭后不再同步听写正文和修改稿。统计继续同步，词典、规则和提示词由各自的开关控制。",
                history,
                false,
            ),
            (
                "sync-edits",
                "同步修改稿",
                if crate::profile::DAILY {
                    "同步之后的手动编辑、恢复原文和自动检测到的修改。"
                } else {
                    "同步之后的手动编辑和恢复原文操作。Lab 自动检测到的修改只保存在本机，可手动导入。"
                },
                edits,
                true,
            ),
        ] {
            let switch = Switch::new(id)
                .checked(checked)
                .accessibility_label(tr(name))
                .disabled(locked || (is_edits && !history))
                .on_change(cx.listener(move |s, on: &bool, _, cx| {
                    let (h, e) = if is_edits {
                        (history, *on)
                    } else {
                        (*on, *on && edits)
                    };
                    if let Some(f) = &mut s.sync.form {
                        f.history = h;
                        f.edits = e;
                        cx.notify();
                    } else {
                        let _ = s.bus.try_send(Event::Sync(Action::Scope(h, e)));
                    }
                }));
            body = body.child(
                setting(cx, tr(name), tr(help), is_edits || self.sync.form.is_some()).child(switch),
            );
        }
        if history && edits && self.sync.connected() {
            body = body.child(
                setting(
                    cx,
                    tr("导入本机已有修改稿"),
                    tr("单独选择将当前已共享听写上已有的本机修改稿纳入同步"),
                    true,
                )
                .child(self.sync_action(
                    "sync-import",
                    "导入已有修改稿",
                    Action::Import,
                    locked,
                )),
            );
        }
        body
    }

    fn sync_setup(&self, f: &Form, locked: bool, cx: &mut Context<Self>) -> Div {
        let header = line()
            .child(title(
                cx,
                "端到端加密同步",
                if f.setup {
                    "仅第一台设备需要填写服务器地址与开通配对码。加密密钥会在后台自动生成。"
                } else {
                    "在已开启同步的设备上点击「生成同步码」，复制并粘贴到下方即可加入同一个同步组。"
                },
            ))
            .child(
                self.segments(
                    "sync-modes",
                    [
                        Button::new("sync-join").label(tr("加入已有设备")).compact(),
                        Button::new("sync-setup")
                            .label(tr("首次开启同步"))
                            .compact(),
                    ],
                    usize::from(f.setup),
                    locked,
                    Event::SyncMode,
                    cx,
                ),
            );
        let secret = |state: &Field, id| {
            let field = state.clone();
            let masked = field.read(cx).presentation().is_masked();
            let toggle = secret::mask_button(id, masked)
                .disabled(locked)
                .on_click(cx.listener(move |_, _, w, cx| {
                    field.update(cx, |input, cx| {
                        let reveal = input.presentation().is_masked();
                        if reveal {
                            input.focus(w, cx);
                        }
                        input.set_masked(!reveal, w, cx);
                    });
                    cx.notify();
                }));
            input(state).disabled(locked).suffix(toggle)
        };
        let field = |state: &Field, id| {
            div().w(px(FIELD_WIDTH)).child(match id {
                Some(id) => secret(state, id),
                None => input(state).disabled(locked),
            })
        };
        let mut body = panel(cx);
        if f.setup {
            body = body
                .child(
                    setting(
                        cx,
                        tr("服务器地址"),
                        tr(if crate::profile::DAILY {
                            "例如 https://sync.example.com"
                        } else {
                            "例如 http://127.0.0.1:8787"
                        }),
                        false,
                    )
                    .child(field(&f.server, None)),
                )
                .child(
                    setting(
                        cx,
                        tr("开通配对码"),
                        tr("在服务端运行 admin create-pairing-code 生成，单次有效"),
                        true,
                    )
                    .child(field(&f.pairing, Some("sync-pairing-mask"))),
                );
        } else {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .py(px(10.))
                    .child(tr("同步码"))
                    .child(secret(&f.invite, "sync-invite-mask")),
            );
        }
        body = body.child(
            setting(cx, tr("设备名称"), tr("将显示在历史记录中"), true).child(field(&f.name, None)),
        );
        body = self.sync_scope(body, locked, cx);
        if f.setup && f.advanced {
            body = body.child(
                setting(
                    cx,
                    tr("应急恢复密钥"),
                    tr("仅当所有已同步设备全部丢失、需要从空白设备恢复云端数据时才需填写"),
                    true,
                )
                .child(field(&f.recovery, Some("sync-recovery-mask"))),
            );
        }
        let mut footer = row_base(cx, true).justify_end();
        if f.setup {
            footer = footer.child(
                Button::new("sync-advanced")
                    .ghost()
                    .compact()
                    .disabled(locked)
                    .label(tr(if f.advanced {
                        "收起应急恢复选项"
                    } else {
                        "所有旧设备都已丢失？使用应急恢复密钥找回"
                    }))
                    .on_click(cx.listener(|s, _, w, cx| {
                        if let Some(f) = s.sync.form.as_mut() {
                            f.recovery
                                .update(cx, |input, cx| input.set_masked(true, w, cx));
                            f.advanced = !f.advanced;
                            cx.notify();
                        }
                    })),
            );
        }
        footer = footer.child(
            Button::new("sync-pair")
                .primary()
                .disabled(locked)
                .label(tr(if f.setup {
                    "开启同步"
                } else {
                    "加入同步"
                }))
                .on_click(cx.listener(|s, _, _, cx| {
                    if let Some(f) = &s.sync.form {
                        let _ = s.bus.try_send(Event::Sync(f.pair(cx)));
                    }
                })),
        );
        group_title(header, body.child(footer))
    }

    fn sync_knowledge(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let mut body = panel(cx);
        let state = self.sync.knowledge.as_ref().unwrap();
        for (domain, name) in [
            (SyncDomain::Dictionary, "词典"),
            (SyncDomain::Rules, "替换规则"),
            (SyncDomain::Prompts, "自定义提示词"),
        ] {
            let bus = self.bus.clone();
            let enabled = state.scopes & domain.knowledge_bit() != 0;
            body = body.child(
                row_base(cx, domain != SyncDomain::Dictionary)
                    .child(tr(name))
                    .child(
                        Switch::new(domain.as_str())
                            .checked(enabled)
                            .accessibility_label(tr(name))
                            .disabled(locked)
                            .on_change(move |on, _, _| {
                                let _ = bus.try_send(Event::Sync(Action::Knowledge(domain, *on)));
                            }),
                    ),
            );
        }
        for (index, conflict) in state.conflicts.iter().enumerate() {
            body = body
                .child(row_base(cx, true).child(tr_format!(
                    "冲突版本 {}",
                    "Conflict {}",
                    index + 1
                )))
                .child(hint(
                    cx,
                    tr(if conflict.domain == SyncDomain::Rules {
                        "同一原词有不同规则。选择要生效的版本，选择前暂停应用这组规则。"
                    } else {
                        "这段提示词有多个版本。选择要保留的版本。"
                    }),
                ));
            for v in &conflict.versions {
                let description = match &v.value {
                    Some(knowledge::Item::Rules(rules)) => rules
                        .iter()
                        .map(|r| {
                            format!(
                                "{} → {} · {} {}",
                                r.rule.keyword,
                                r.rule.replacement,
                                super::rules::MODES
                                    .iter()
                                    .find(|(id, _)| *id == r.rule.match_mode)
                                    .map(|(_, label)| tr(label))
                                    .unwrap_or_else(|| tr("替换规则")),
                                if r.rule.enabled { "" } else { tr("已停用") }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                    Some(knowledge::Item::Prompt(t)) => t.clone(),
                    Some(knowledge::Item::Word) => conflict.key.clone(),
                    None => tr("删除此项或恢复内置默认值").into(),
                };
                let action = Action::Resolve {
                    domain: conflict.domain,
                    key: conflict.key.clone(),
                    selected: v.id.clone(),
                    expected: conflict.versions.iter().map(|x| x.id.clone()).collect(),
                };
                body = body.child(
                    row_base(cx, false)
                        .child(div().flex_1().min_w_0().child(description))
                        .child(self.sync_action(
                            gpui_kit::SharedString::from(format!("sync-version-{index}-{}", v.id)),
                            "使用此版本",
                            action,
                            locked,
                        )),
                );
            }
        }
        group_title(
            title(
                cx,
                "词典、替换规则与提示词",
                "首次开启会合并本机和其他设备的已有内容。每台设备可独立选择。",
            ),
            body,
        )
    }

    fn sync_status(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let Some(s) = &self.sync.status else {
            return line().child(self.sync_action("sync-refresh", "刷新", Action::Status, locked));
        };
        let pending = s.pending_ops_count + s.pending_stats_count;
        let (badge, color) = if self.sync.syncing || s.status == "syncing" {
            (tr_format!("正在同步…", "Syncing…"), cx.theme().primary)
        } else if self.sync.busy {
            (tr("处理中…").into(), cx.theme().primary)
        } else {
            match s.status.as_str() {
                "disabled" => (tr("已关闭").into(), cx.theme().muted_foreground),
                "revoked" => (tr("凭证已吊销").into(), cx.theme().danger),
                "error" => (tr("同步错误").into(), cx.theme().danger),
                "waiting" => (tr("等待重试").into(), cx.theme().warning),
                _ if pending > 0 => (
                    tr_format!("待发 {pending} 项", "{pending} pending"),
                    cx.theme().primary,
                ),
                _ if s.last_sync_at.is_none() => {
                    (tr("尚未同步").to_string(), cx.theme().muted_foreground)
                }
                _ => (tr("已同步").into(), cx.theme().success),
            }
        };
        let mut actions = line().child(hint(cx, badge).text_color(color));
        if self.sync.connected() {
            actions = actions.child(
                self.sync_action("sync-now", "立即同步 / 重试", Action::Sync, locked)
                    .ghost(),
            );
        }
        let mut body = panel(cx);
        if let Some(e) = &s.last_error
            && self.sync.error.is_none()
        {
            body = body.child(
                row_base(cx, false)
                    .child(tr("错误信息"))
                    .child(hint(cx, problem(e)).text_color(cx.theme().danger)),
            );
        }
        body = body.child(
            row_base(cx, false)
                .child(tr("最近同步"))
                .child(time(s.last_sync_at.as_deref())),
        );
        if s.configured {
            let (ops, stats) = (s.pending_ops_count, s.pending_stats_count);
            body = body.child(row_base(cx, true).child(tr("待发送队列")).child(tr_format!(
                "{ops} 条历史操作 · {stats} 个统计分片",
                "{ops} operations · {stats} statistics shards"
            )));
        }
        body = body.child(
            row_base(cx, true)
                .child(tr("设备 ID"))
                .child(hint(cx, s.device_id.clone())),
        );
        if self.sync.connected() && !s.devices.is_empty() {
            let mut devices = div().flex().flex_col().min_w_0().gap(px(8.)).flex_1();
            for (idx, d) in s.devices.iter().enumerate() {
                let id = d.device_id.clone();
                let name = if d.is_local {
                    format!("{} · {}", d.device_name, tr("本机"))
                } else {
                    d.device_name.clone()
                };
                let mut item = line()
                    .justify_end()
                    .child(div().min_w_0().text_ellipsis().child(name))
                    .child(hint(cx, time(d.last_synced_at.as_deref())));
                if !d.is_local {
                    if self.sync.removing.as_ref() == Some(&id) {
                        item = item
                            .child(
                                Button::new(("keep-device", idx))
                                    .compact()
                                    .ghost()
                                    .label(tr("取消"))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.sync.removing = None;
                                        cx.notify()
                                    })),
                            )
                            .child(
                                self.sync_action(
                                    ("confirm-device", idx),
                                    "确认移除",
                                    Action::Remove(id),
                                    locked,
                                )
                                .danger()
                                .compact(),
                            );
                        devices = devices.child(hint(
                            cx,
                            tr("移除后该设备需要重新配对，已同步的历史和用量会保留。"),
                        ));
                    } else {
                        item = item.child(
                            Button::new(("remove-device", idx))
                                .ghost()
                                .compact()
                                .label(tr("移除设备"))
                                .disabled(locked)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.sync.removing = Some(id.clone());
                                    cx.notify();
                                })),
                        );
                    }
                }
                devices = devices.child(item);
            }
            body = body.child(row_base(cx, true).child(tr("已关联设备")).child(devices));
        }
        group_title(line().child(tr("同步状态")).child(actions), body)
    }

    fn sync_connected(&self, locked: bool, cx: &mut Context<Self>) -> Div {
        let p = &self.sync;
        let mut add = line().justify_end().child(self.sync_action(
            "sync-invite",
            if p.invite.is_some() {
                "重新生成"
            } else {
                "生成同步码"
            },
            Action::Invite,
            locked,
        ));
        if let Some(invite) = &p.invite {
            let value = invite.invite_code.clone();
            add = add.child(
                self.button("sync-copy-code", tr("复制同步码"), move || {
                    Event::Copy(value.clone())
                })
                .ghost(),
            );
        }
        let mut invites = panel(cx).child(row_base(cx, false).child(tr("同步码")).child(add));
        if let Some(invite) = &p.invite {
            let expires = time(Some(&invite.expires_at));
            invites = invites.child(secret_text(&invite.invite_code)).child(
                hint(
                    cx,
                    tr_format!(
                        "有效期至 {expires}，仅可使用一次。同步码包含长期恢复密钥，请勿公开。",
                        "Single use until {expires}. Includes the recovery key. Keep it private."
                    ),
                )
                .pb(px(10.)),
            );
        }
        let mut scope = title(
            cx,
            "本机同步范围",
            "统计包含日期、应用名、模型名和用量汇总。从所有设备删除的记录会在其他设备上线后删除。",
        );
        if p.status.as_ref().is_some_and(|s| s.scope_sync_pending) {
            scope = scope
                .child(hint(cx, tr("本机已生效 · 待服务端确认")).text_color(cx.theme().warning));
        }
        let mut key_actions = line().justify_end();
        if let Some(key) = p.key.clone() {
            key_actions = key_actions
                .child(
                    self.button("sync-copy-key", tr("复制"), move || {
                        Event::Copy(key.clone())
                    })
                    .ghost(),
                )
                .child(
                    Button::new("sync-hide-key")
                        .label(tr("隐藏"))
                        .ghost()
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.sync.key = None;
                            cx.notify()
                        })),
                );
        } else {
            key_actions = key_actions.child(
                self.sync_action("sync-show-key", "查看恢复密钥", Action::Reveal, locked)
                    .ghost(),
            );
        }
        let mut recovery = panel(cx).child(
            row_base(cx, false)
                .child(tr("应急恢复密钥"))
                .child(key_actions),
        );
        if let Some(key) = &p.key {
            recovery = recovery.child(secret_text(key));
        }
        recovery=recovery.child(setting(cx,tr("本机连接"),tr("只停止本机同步，其他设备仍会列出本机。要从列表移除它，可在另一台已关联设备上操作。"),true)
            .child(self.sync_action("sync-disconnect","断开此同步空间",Action::Disconnect,locked).ghost().text_color(cx.theme().danger)));
        div().flex().flex_col().gap(px(24.)).flex_shrink_0()
            .child(group_title(title(cx,"添加其他设备","在其他设备上打开「设置 → 同步 → 加入已有设备」，粘贴下方同步码即可一键加入，无需手动配置服务器或密钥。"),invites))
            .child(group_title(scope,self.sync_scope(panel(cx),locked,cx)))
            .child(self.sync_knowledge(locked,cx))
            .child(group_title(title(cx,"应急恢复与断开","平时添加新设备请直接用上方「生成同步码」。仅当所有设备全部丢失时，才需要用此密钥找回云端数据。"),recovery))
    }

    pub(super) fn sync_page(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let locked = locked || self.sync.busy || self.sync.syncing;
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .text_size(px(inputs::FONT));
        let mut intro = div().flex().flex_col().gap(px(5.)).child(hint(
            cx,
            tr(if crate::profile::DAILY {
                "配对后自动同步新增内容，配对前的本机历史不会上传。"
            } else {
                "Lab 仅连接本机测试服务。配对后自动同步新增内容，配对前的本机历史不会上传。"
            }),
        ));
        if self.sync_sandbox {
            intro = intro.child(
                hint(
                    cx,
                    tr("临时测试模式。关窗后继续同步，从托盘退出时删除临时数据。"),
                )
                .text_color(cx.theme().warning),
            );
        }
        if self.sync.key.is_some() {
            intro = intro.child(
                hint(cx, tr("请妥善备份密钥，所有设备丢失时需要用它恢复数据。"))
                    .text_color(cx.theme().warning),
            );
        }
        if self.sync.busy {
            intro = intro.child(hint(cx, tr("处理中…")).text_color(cx.theme().primary));
        } else if let Some(error) = self
            .sync
            .error
            .as_ref()
            .or(self.sync.background_error.as_ref())
        {
            intro = intro.child(hint(cx, error.clone()).text_color(cx.theme().danger));
        } else if let Some(note) = &self.sync.note {
            intro = intro.child(hint(cx, note.clone()).text_color(cx.theme().success));
        }
        page = page.child(intro);
        if self.sync.connected() {
            page = page.child(self.sync_connected(locked, cx));
        } else if self.sync.status.is_some() {
            self.sync.form.get_or_insert_with(|| Form::new(w, cx));
            page = page.child(self.sync_setup(self.sync.form.as_ref().unwrap(), locked, cx));
        }
        page.child(self.sync_status(locked, cx))
    }
}

fn secret_text(value: &str) -> Div {
    // Long opaque tokens need break opportunities on both text backends. Copy the untouched value.
    let lines = value
        .as_bytes()
        .chunks(52)
        .map(|v| String::from_utf8_lossy(v))
        .collect::<Vec<_>>()
        .join("\n");
    div().text_size(px(12.)).py(px(8.)).child(lines)
}

#[cfg(all(test, feature = "settings-ui-tests"))]
mod tests {
    use super::*;
    use gpui_kit::{self as gpui, AppContext, Focusable, TestAppContext, test::TestWindowExt};

    #[gpui::test]
    async fn sync_form_scopes_and_private_fields(cx: &mut TestAppContext) {
        let (handle, shell, rx) =
            super::super::settings_tests::mount(cx, Page::Sync, &Default::default());
        let dir = tempfile::tempdir().unwrap();
        let db = voicex_core::storage::Database::open(dir.path()).unwrap();
        let reply = sync::execute(
            &db,
            "fixture",
            sync::Request {
                space: None,
                action: Action::Status,
            },
        )
        .await
        .unwrap();
        cx.update(|cx| shell.update(cx, |s, cx| s.sync_done(Ok(Box::new(reply)), cx)));
        let click = |cx: &mut TestAppContext, id: &'static str| {
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                w.click(id, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        handle.update(cx, |_, w, _| w.activate_window()).unwrap();
        cx.run_until_parked();
        click(cx, "sync-invite-mask");
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            let f = shell.read(cx).sync.form.as_ref().unwrap();
            assert!(w.is_window_active());
            assert!(f.invite.read(cx).focus_handle(cx).is_focused(w));
            assert!(!f.invite.read(cx).presentation().is_masked());
            f.name.clone().update(cx, |input, cx| input.focus(w, cx));
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let f = shell.read(cx).sync.form.as_ref().unwrap();
            assert!(f.invite.read(cx).presentation().is_masked());
        });
        click(cx, "sync-setup");
        let Event::SyncMode(mode) = rx.try_recv().unwrap() else {
            panic!()
        };
        cx.update(|cx| shell.update(cx, |s, cx| s.sync_mode(mode, cx)));
        click(cx, "sync-history");
        click(cx, "sync-advanced");
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find("sync-edits").disabled(), Some(true));
            let form = shell.read(cx).sync.form.as_ref().unwrap();
            for (field, value) in [
                (form.name.clone(), "Fixture"),
                (form.recovery.clone(), "hidden-key"),
            ] {
                field.update(cx, |input, cx| input.set_value(value, w, cx));
            }
        })
        .unwrap();
        click(cx, "sync-advanced");
        click(cx, "sync-pair");
        let Event::Sync(Action::Pair {
            setup: Some((_, key)),
            history,
            edits,
            name,
            ..
        }) = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert!(!history && !edits && key.is_empty() && name == "Fixture");
        cx.update(|cx| {
            shell.update(cx, |s, cx| {
                let status = s.sync.status.as_mut().unwrap();
                status.configured = true;
                status.status = "active".into();
                s.sync.form = None;
                s.sync.key = Some("fixture".into());
                cx.notify();
            })
        });
        click(cx, "sync-hide-key");
        cx.update(|cx| {
            shell.update(cx, |s, _| {
                assert!(s.sync.key.is_none());
                s.sync.key = Some("fixture".into());
                s.leave_form(Page::Sync);
                assert!(s.sync.key.is_none() && s.sync.status.is_none());
            })
        });
    }
}
