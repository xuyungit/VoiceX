pub(super) mod checks;
use super::inputs::{hint, input, line, picker, section};
use super::routes::{self, Target};
use super::*;
use crate::connection_check::checkable;
use crate::inputs::{Action, Edit, Settings};
use gpui_kit::{
    Entity,
    assets::IconName,
    component::button::DropdownButton,
    component::input::{InputEvent, InputState},
};
use voicex_core::settings::llm;
use voicex_core::settings::services::{Account, ROUTES, Services, Task, defaults};
use voicex_core::settings::services::{AuthKind, BAILIAN, BAILIAN_ROUTES, provider_id};
use voicex_core::settings::services::{VOLC_ARK, VOLC_ASR, VOLC_PRODUCTS, VOLC_TTS, volc_official};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Cloud,
    Local,
    Model,
}

#[derive(Clone)]
enum ServiceChoice<T> {
    Select(T),
    Add,
    Manage,
    Local(LocalEngine),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LocalEngine {
    Recognition(crate::asr::providers::Engine),
    Reading(crate::reading::Engine),
}

#[derive(Default)]
pub(super) struct LocalLibrary {
    pub requested: bool,
    pub voice_packages: Option<Vec<&'static str>>,
    pub asr: Option<(
        crate::asr::providers::Engine,
        super::recognition::local_models::Session,
    )>,
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) checks: checks::Checks,
    pub tab: Tab,
    pub local_engine: Option<LocalEngine>,
    pub library: LocalLibrary,
    inventory: Vec<(LocalEngine, LocalStatus)>,
    pub coli: Option<[Entity<InputState>; 2]>,
    pub access: std::collections::BTreeMap<(String, u64), std::collections::BTreeMap<String, bool>>,
    pub neu_source: Option<crate::tts::neutts::Source>,
    pub(super) editor: Option<Editor>,
    pub reading_tab: super::reading::ReadingTab,
    pub(super) nav: super::routes::Navigation,
    return_target: Option<Target>,
    pub resume_asr: Option<crate::asr::Service>,
    pub resume_voice: Option<crate::reading::Engine>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Commit {
    Save,
    Delete,
}

pub(super) struct Editor {
    account: Account,
    saved: bool,
    pub(super) key: Secret,
    secondary: Secret,
    name: Entity<InputState>,
    target: Entity<InputState>,
    resource: Entity<InputState>,
    initial_name: String,
    project: Entity<InputState>,
    confirm: Option<Commit>,
    advanced: bool,
}
fn provider(slot: &str) -> &'static str {
    match provider_id(slot) {
        "openai" => "OpenAI",
        "deepseek" => "DeepSeek",
        BAILIAN => tr("阿里云百炼"),
        "volcengine" => tr("火山引擎"),
        "google" if slot == "asr:google" => "Google Cloud STT",
        "google" => "Google Gemini",
        "tencent" => tr("腾讯云"),
        "mimo" => "MiMo",
        "azure" => "Azure Speech",
        "cohere" => "Cohere",
        "assemblyai" => "AssemblyAI",
        "deepgram" => "Deepgram",
        "soniox" => "Soniox",
        "elevenlabs" => "ElevenLabs",
        "baidu" => tr("百度"),
        "stepaudio" => "StepAudio",
        "anthropic" => "Anthropic",
        _ => tr("自定义接口"),
    }
}

// Sort the visible choices only. Connection names and translated labels
// must not move accounts away from their provider or change their saved order.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ProviderOrder {
    custom: bool,
    name: String,
}

impl ProviderOrder {
    pub(crate) fn named(name: &str) -> Self {
        Self {
            custom: false,
            name: crate::i18n::english_text(name).to_ascii_lowercase(),
        }
    }

    pub(super) fn slot(slot: &str, account: Option<&Account>) -> Self {
        Self {
            custom: slot.starts_with("custom") || account.is_some_and(custom_target),
            ..Self::named(provider(slot))
        }
    }

    pub(crate) fn account(account: &Account) -> Self {
        Self::slot(&account.slot, Some(account))
    }

    pub(super) fn speech(
        slot: Option<String>,
        name: &str,
        id: Option<&str>,
        registry: &Services,
    ) -> Self {
        match slot {
            Some(slot) => Self::slot(&slot, id.and_then(|id| registry.get(id))),
            None => Self::named(name),
        }
    }
}

fn volc_name(slot: &str) -> &'static str {
    match slot {
        VOLC_ASR => tr("豆包语音（旧版）"),
        VOLC_TTS => tr("豆包语音"),
        VOLC_ARK => tr("火山方舟"),
        _ => unreachable!(),
    }
}
// Several adapters share one entry in the provider picker. Keep the
// adapter on the draft so its endpoint and region options are preserved.
fn provider_choice(slot: &str) -> &str {
    match slot {
        "asr:openai" => "llm:openai",
        "asr:gemini" => "llm:gemini",
        "tts:mimo" => "asr:mimo",
        s if VOLC_PRODUCTS.contains(&s) => VOLC_TTS,
        s => s,
    }
}

fn connection_options(slot: &str) -> Vec<(String, String)> {
    let mut choices = ROUTES
        .iter()
        .copied()
        .filter(|s| provider_choice(s) == *s && (*s == slot || !BAILIAN_ROUTES.contains(s)))
        .chain([BAILIAN, "custom"])
        .map(|s| {
            (
                if s == VOLC_TTS {
                    provider(s).into()
                } else {
                    product(s)
                },
                s.to_owned(),
            )
        })
        .collect::<Vec<_>>();
    choices.sort_by_cached_key(|(_, key)| ProviderOrder::slot(key, None));
    choices
}

fn product(slot: &str) -> String {
    let p = provider(slot);
    match slot {
        "asr:funasr" => format!("{p} · Fun-ASR"),
        "asr:qwen" => format!("{p} · Qwen ASR"),
        VOLC_ASR | VOLC_TTS | VOLC_ARK => format!("{p} · {}", volc_name(slot)),
        "llm:qwen" | "tts:aliyun" => {
            format!("{p} · {}", slot.split_once(':').unwrap().0.to_uppercase())
        }
        _ => p.into(),
    }
}
fn base_name(a: &Account) -> &str {
    let name = a.name.trim();
    // Older unnamed custom connections stored the full URL in the name field.
    if !name.is_empty()
        && name != a.access.target
        && !name.starts_with("http://")
        && !name.starts_with("https://")
    {
        return name;
    }
    if VOLC_PRODUCTS.contains(&a.slot.as_str()) {
        volc_name(&a.slot)
    } else {
        provider(&a.slot)
    }
}

fn connection_name(a: &Account, services: &Services) -> String {
    let base = base_name(a);
    let mut matches = services
        .accounts
        .iter()
        .filter(|b| provider(&a.slot) == provider(&b.slot) && base_name(b) == base);
    let number = matches.clone().take_while(|b| a.id != b.id).count() + 1;
    if number == 1 && matches.nth(1).is_none() {
        base.to_owned()
    } else {
        format!("{base} · {number}")
    }
}

pub(crate) fn label(a: &Account, services: &Services) -> String {
    let name = connection_name(a, services);
    let vendor = provider(&a.slot);
    if name.starts_with(vendor) {
        name
    } else {
        format!("{vendor} · {name}")
    }
}

fn custom_target(a: &Account) -> bool {
    let slot = a.slot.as_str();
    let target = a.access.target.trim_end_matches('/');
    match slot {
        s if s.starts_with("custom") => true,
        BAILIAN | VOLC_TTS | "llm:gemini" => false,
        VOLC_ASR => !volc_official(&a.access.target),
        "llm:openai" | "asr:openai" => !llm::is_official_openai_base_url(target),
        "asr:qwen" | "asr:funasr" | "llm:qwen" => a.bailian_region().is_none(),
        _ => target != defaults(slot).target.trim_end_matches('/'),
    }
}

fn credential_url(a: &Account) -> Option<&'static str> {
    if custom_target(a) {
        return None;
    }
    Some(match a.slot.as_str() {
        VOLC_ASR | VOLC_TTS => "https://console.volcengine.com/speech",
        VOLC_ARK => "https://console.volcengine.com/ark",
        "asr:google" => "https://console.cloud.google.com/iam-admin/serviceaccounts",
        _ => match provider_id(&a.slot) {
            BAILIAN => "https://help.aliyun.com/zh/model-studio/get-api-key/",
            "openai" => "https://platform.openai.com/api-keys",
            "google" => "https://aistudio.google.com/apikey",
            "anthropic" => "https://platform.claude.com/settings/keys",
            "deepseek" => "https://platform.deepseek.com/api_keys",
            "mimo" => "https://platform.xiaomimimo.com/#/console/api-keys",
            "stepaudio" => "https://platform.stepfun.com/interface-key",
            "cohere" => "https://dashboard.cohere.com/api-keys",
            "elevenlabs" => "https://elevenlabs.io/app/developers/api-keys",
            "assemblyai" => "https://www.assemblyai.com/dashboard/api-keys",
            "deepgram" => "https://console.deepgram.com/",
            "soniox" => "https://console.soniox.com/",
            "baidu" => "https://console.bce.baidu.com/ai/#/ai/speech/overview/index",
            "tencent" => "https://console.cloud.tencent.com/cam/capi",
            "azure" => {
                "https://portal.azure.com/#view/HubsExtension/BrowseResource/resourceType/Microsoft.CognitiveServices%2Faccounts"
            }
            _ => return None,
        },
    })
}

pub(super) fn task_name(task: Task) -> &'static str {
    tr(match task {
        Task::Polish => "听写润色",
        Task::Translate => "听写翻译",
        Task::ReadTranslate => "翻译朗读",
        Task::Summary => "概要朗读",
        Task::Preprocess => "朗读前整理",
    })
}
fn usage(p: &Settings, a: &Account, details: bool) -> Vec<(&'static str, Target)> {
    let mut links = Vec::new();
    let recognition = super::recognition::connection_slot(p.asr.selected_service());
    let reading = p.read.engine.map(|e| format!("tts:{}", e.id()));
    for (slot, id) in &p.services.bindings {
        if *id != a.id {
            continue;
        }
        if slot.starts_with("asr:") && (details || recognition.as_ref() == Some(slot)) {
            links.push((
                match slot.as_str() {
                    "asr:qwen" if details => "Qwen ASR",
                    "asr:funasr" if details => "Fun-ASR",
                    _ => tr("语音识别"),
                },
                Target::Recognition,
            ));
        } else if slot.starts_with("tts:") && (details || reading.as_ref() == Some(slot)) {
            links.push((tr("朗读声音"), Target::Voice));
        }
    }
    if p.default_model.account == a.id {
        links.push((tr("默认语言模型"), Target::DefaultModel));
    }
    // Summarize followers once under the default, expand them before editing.
    for t in Task::ALL {
        let model = p
            .services
            .tasks
            .get(&t)
            .or_else(|| details.then_some(&p.default_model));
        if model.is_some_and(|m| m.account == a.id) {
            links.push((task_name(t), Target::Task(t)));
        }
    }
    links
}
fn detail_row(cx: &App, title: &'static str, uses: Vec<(&'static str, Target)>) -> Div {
    let value = if uses.is_empty() {
        tr("尚未使用").to_string()
    } else {
        uses.into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>()
            .join("  ·  ")
    };
    line()
        .justify_start()
        .child(hint(cx, title).flex_shrink_0())
        .child(div().min_w_0().flex_1().text_size(px(13.)).child(value))
}

// Opening a model store may recover interrupted downloads. Keep that work off
// the render thread. A newer installation event supersedes a pending probe.
enum LocalStatus {
    Checking { _task: gpui_kit::Task<()> },
    Installed(bool),
}

impl Panel {
    pub(super) fn probe(&mut self, engine: LocalEngine, cx: &mut Context<Shell>) {
        if self.inventory.iter().any(|(e, _)| *e == engine) {
            return;
        }
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |shell, cx| {
            let ready = bg
                .spawn(async move {
                    match engine {
                        LocalEngine::Recognition(e) => crate::asr::local::installed(e),
                        LocalEngine::Reading(e) => e
                            .local_inventory(false)
                            .is_ok_and(|models| e.voice_installed(&models)),
                    }
                })
                .await;
            let _ = shell.update(cx, |s, cx| {
                s.services.set_installed(engine, ready);
                cx.notify();
            });
        });
        self.inventory
            .push((engine, LocalStatus::Checking { _task: task }));
    }

    pub(super) fn installed(&self, engine: LocalEngine) -> bool {
        self.inventory
            .iter()
            .any(|(e, state)| *e == engine && matches!(state, LocalStatus::Installed(true)))
    }

    pub(super) fn set_installed(&mut self, engine: LocalEngine, installed: bool) {
        self.inventory.retain(|(e, _)| *e != engine);
        self.inventory
            .push((engine, LocalStatus::Installed(installed)));
    }
}
impl Shell {
    pub(crate) fn voice_models_updated(&mut self, engine: crate::reading::Engine, ready: bool) {
        self.services
            .set_installed(LocalEngine::Reading(engine), ready);
    }
}

// Only an explicit binding gets a checkmark, even for a single usable account.
pub(super) fn speech_choices<T: Copy + Eq>(
    registry: &Services,
    entries: impl Iterator<Item = (String, T, bool)>,
    selected: T,
    slot: fn(T) -> Option<String>,
) -> (Vec<(String, (T, Option<String>))>, (T, Option<String>)) {
    let mut items = Vec::new();
    let mut value = (selected, None);
    for (name, engine, available) in entries {
        if !available {
            continue;
        }
        let Some(key) = slot(engine) else {
            items.push((name, (engine, None)));
            continue;
        };
        let bound = registry.bound(&key);
        for a in registry
            .accounts
            .iter()
            .filter(|a| a.complete() && a.supports(&key))
        {
            let item = (engine, Some(a.id.clone()));
            if engine == selected && Some(a) == bound {
                value = item.clone();
            }
            let title = label(a, registry);
            let suffix = title.strip_prefix(provider(&a.slot)).unwrap_or(&title);
            let title = if VOLC_PRODUCTS.contains(&a.slot.as_str()) {
                title
            } else {
                format!("{name}{suffix}")
            };
            items.push((title, item));
        }
    }
    (items, value)
}
impl Editor {
    fn new(
        mut a: Account,
        saved: bool,
        services: &Services,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let mut field =
            |value: &str| cx.new(|cx| InputState::new(w, cx).default_value(value.to_owned()));
        let initial_name = connection_name(&a, services);
        let name = field(&initial_name);
        let target = field(&a.access.target);
        let project = field(&a.access.project);
        if a.slot == "custom" {
            a.access.resource = "chat_completions".into();
        }
        if a.legacy_volc() && volc_official(&a.access.target) && a.access.resource.trim().is_empty()
        {
            a.access.resource = defaults(VOLC_ASR).resource;
        }
        let resource = field(&a.access.resource);
        let key = Secret::new(saved && a.has_key, w, cx);
        let secondary = Secret::new(saved && a.has_secondary, w, cx);
        for field in [
            &target,
            &resource,
            &name,
            &project,
            &key.field,
            &secondary.field,
        ] {
            cx.subscribe_in(field, w, |s, field, event: &InputEvent, w, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let Some(e) = s.services.editor.as_mut() else {
                    return;
                };
                e.confirm = None;
                if e.saved
                    && ((*field == e.target && e.account.slot != BAILIAN)
                        || (*field == e.resource
                            && matches!(
                                e.account.slot.as_str(),
                                "tts:azure" | "asr:google" | "asr:assemblyai"
                            )))
                {
                    let original = !e.draft(cx).destination_changed(&e.account);
                    e.key.reset(original && e.account.has_key, w, cx);
                    e.secondary
                        .reset(original && e.account.has_secondary, w, cx);
                }
                cx.notify();
            })
            .detach();
        }
        Self {
            account: a,
            saved,
            name,
            target,
            project,
            resource,
            initial_name,
            key,
            secondary,
            confirm: None,
            advanced: false,
        }
    }
    fn draft(&self, cx: &App) -> Account {
        let mut a = self.account.clone();
        let val = |f: &Entity<InputState>| f.read(cx).value().trim().to_owned();
        let name = val(&self.name);
        if name != self.initial_name {
            a.name = name;
        }
        a.access.key = self.key.draft(cx).trim().into();
        a.access.secondary = self.secondary.draft(cx).trim().into();
        a.access.target = val(&self.target);
        if a.slot.starts_with("custom") && a.name.is_empty() {
            a.name = val(&self.target);
        }
        a.access.project = val(&self.project);
        a.access.resource = val(&self.resource);
        if a.legacy_volc() && !volc_official(&a.access.target) {
            a.volc_peer = None;
        }
        a
    }
}
fn split_action(
    id: impl Into<gpui_kit::ElementId>,
    button: Button,
    alternative: &'static str,
    disabled: bool,
    cx: &Context<Shell>,
    run: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + Clone + 'static,
) -> DropdownButton {
    let shell = cx.entity().downgrade();
    DropdownButton::new(id)
        .button(button)
        .disabled(disabled)
        .menu_accessibility_label(alternative)
        .dropdown_menu(move |menu, w, cx| {
            dropdown::dismiss_commands_on_resize(w, cx);
            let shell = shell.clone();
            let run = run.clone();
            menu.item(inputs::menu_label(alternative).on_click(move |_, w, cx| {
                let _ = shell.update(cx, |s, cx| run(s, w, cx));
            }))
        })
}

impl Shell {
    fn commit_connection(&mut self, action: Commit, w: &Window, cx: &mut Context<Self>) {
        let Some(e) = self.services.editor.as_mut() else {
            return;
        };
        let draft = e.draft(cx);
        if e.saved
            && e.confirm != Some(action)
            && (action == Commit::Delete
                || draft.scope_changed(&e.account)
                || !draft.access.key.is_empty()
                || !draft.access.secondary.is_empty())
        {
            e.confirm = Some(action);
            cx.notify();
            return;
        }
        e.confirm = None;
        self.services.checks.check_after_save =
            (action == Commit::Save).then(|| (draft.id.clone(), w.window_handle()));
        let edit = match action {
            Commit::Delete => Edit::RemoveAccount(draft.id, true),
            Commit::Save => Edit::Account(Box::new(draft)),
        };
        let _ = self.bus.try_send(Event::Inputs(Action::Save(edit)));
    }

    pub(super) fn open_account(
        &mut self,
        a: Account,
        saved: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let a = if !saved && a.legacy_volc() {
            Account::new(VOLC_TTS)
        } else {
            a
        };
        let services = &self.inputs.settings.as_ref().unwrap().services;
        self.services.editor = Some(Editor::new(a, saved, services, w, cx));
        cx.notify();
    }
    pub(super) fn hide_connection(&self, w: &mut Window, cx: &mut App) {
        if let Some(e) = &self.services.editor {
            e.key.hide(w, cx);
            e.secondary.hide(w, cx);
        }
    }
    pub(crate) fn verified_voice(&mut self, key: crate::connection_check::Scope) {
        self.services
            .checks
            .tested(&key, voicex_core::settings::services::Capability::Tts);
    }
    pub(crate) fn service_save_failed(&mut self) {
        self.services.checks.check_after_save = None;
    }
    pub(crate) fn refresh_saved_connection(&mut self, cx: &mut Context<Self>) {
        if let Some((id, window)) = self.services.checks.check_after_save.take()
            && let Some(a) = self
                .inputs
                .settings
                .as_ref()
                .and_then(|s| s.services.get(&id))
            && checkable(a)
            && a.complete()
        {
            self.services
                .checks
                .start((id, a.revision), window, &self.bus, cx);
        }
    }
    pub(crate) fn services_saved(&mut self) {
        let added = self
            .services
            .editor
            .as_ref()
            .filter(|e| !e.saved)
            .and_then(|e| {
                self.services
                    .return_target
                    .map(|target| (target, e.account.id.clone()))
            });
        self.services.editor = None;
        self.services.coli = None;
        self.services.library = LocalLibrary::default();
        self.return_from_connection();
        if let Some((target, id)) = added
            && let Some(p) = &self.inputs.settings
            && let Some(a) = p.services.get(&id)
        {
            self.services.nav.candidate = routes::candidates(p, a)
                .into_iter()
                .map(|(_, c)| c)
                .find(|c| c.target() == target);
        }
        self.models.task = None;
        self.language_changed();
        self.voice_pickers = None;
    }
    fn return_from_connection(&mut self) {
        if self.services.return_target.take().is_some() {
            self.back();
        }
    }

    pub(super) fn reset_navigation(&mut self) {
        self.services.return_target = None;
        self.services.resume_asr = None;
        self.services.resume_voice = None;
        self.services.nav = Default::default();
    }

    pub(super) fn open_connection(
        &mut self,
        slot: Option<&str>,
        account: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = match account {
            Some(id) => {
                let Some(a) = self
                    .inputs
                    .settings
                    .as_ref()
                    .and_then(|p| p.services.get(id))
                else {
                    return;
                };
                a.clone()
            }
            None => Account::new(match slot.unwrap_or("llm:openai") {
                key if BAILIAN_ROUTES.contains(&key) => BAILIAN,
                x if x.starts_with("custom:") => "custom",
                x => voicex_core::settings::services::speech_source(x),
            }),
        };
        let saved = account.is_some();
        let origin = if let Some(task) = self.models.task.as_ref().and_then(|f| f.task) {
            Target::Task(task)
        } else {
            match self.inputs.page {
                Page::Recognition => Target::Recognition,
                Page::Reading => Target::Voice,
                _ => Target::DefaultModel,
            }
        };
        if let Some(editor) = &self.services.editor
            && editor.account.id != target.id
            && editor.draft(cx) != editor.account
        {
            let page = self.inputs.page;
            let id = editor.account.id.clone();
            let message = format!("{} · {}", tr("管理连接"), editor.initial_name);
            self.confirm_discard(message, w, cx, move |s, w, cx| {
                if s.inputs.page == page
                    && s.services
                        .editor
                        .as_ref()
                        .is_some_and(|e| e.account.id == id)
                {
                    s.show_connection(target.clone(), saved, origin, w, cx);
                }
            });
            return;
        }
        self.after_draft(w, cx, move |s, w, cx| {
            s.show_connection(target.clone(), saved, origin, w, cx)
        });
    }

    fn show_connection(
        &mut self,
        target: Account,
        saved: bool,
        origin: Target,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remember(w, cx);
        self.services.return_target = Some(origin);
        match self.inputs.page {
            Page::Recognition => {
                self.services.resume_asr = self.asr_form.as_ref().map(|f| f.service)
            }
            Page::Reading => {
                self.services.resume_voice = self.speech_form.as_ref().and_then(|f| f.setup)
            }
            _ => {}
        }
        self.services.tab = Tab::Cloud;
        if let Some(editor) = &mut self.services.editor
            && editor.account.id == target.id
        {
            editor.confirm = None;
        } else {
            self.open_account(target, saved, w, cx);
        }
        if self.inputs.page != Page::Services {
            let _ = self
                .bus
                .try_send(Event::Inputs(Action::Navigate(Page::Services)));
        }
        cx.notify();
    }

    pub(super) fn service_picker<T: Clone + PartialEq + 'static>(
        id: &'static str,
        locked: bool,
        choices: Vec<(String, T)>,
        value: T,
        slot: Option<String>,
        account: Option<String>,
        local: Option<LocalEngine>,
        change: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Div {
        let selected = choices.iter().position(|(_, v)| *v == value);
        let divider = choices.len();
        let mut options = choices
            .into_iter()
            .map(|(name, v)| (name, ServiceChoice::Select(v), true))
            .collect::<Vec<_>>();
        options.push((tr("添加连接…").into(), ServiceChoice::Add, true));
        if account.is_some() {
            options.push((tr("管理连接…").into(), ServiceChoice::Manage, true));
        }
        if let Some(engine) = local {
            options.push((
                tr("管理本地模型…").into(),
                ServiceChoice::Local(engine),
                true,
            ));
        }
        let shell = cx.entity().downgrade();
        dropdown::grouped(
            id.into(),
            inputs::FIELD_WIDTH,
            locked,
            options,
            selected,
            (divider > 0).then_some(divider),
            move |picked, w, cx| {
                let _ = shell.update(cx, |s, cx| {
                    match picked {
                        ServiceChoice::Local(engine) => {
                            s.after_draft(w, cx, move |s, w, cx| s.open_local_files(engine, w, cx))
                        }
                        ServiceChoice::Select(v) => {
                            s.services.nav.candidate = None;
                            change(s, v, w, cx)
                        }
                        ServiceChoice::Add => s.open_connection(slot.as_deref(), None, w, cx),
                        ServiceChoice::Manage => {
                            s.open_connection(slot.as_deref(), account.as_deref(), w, cx)
                        }
                    }
                    cx.notify();
                });
            },
            cx,
        )
    }

    pub(super) fn auth_repair(&self, a: &Account, locked: bool, cx: &Context<Self>) -> Option<Div> {
        if !self.services.checks.auth_failed(a) {
            return None;
        }
        let (id, slot) = (a.id.clone(), a.slot.clone());
        Some(
            line()
                .flex_wrap()
                .child(hint(cx, tr("认证失败，请检查凭据和地域")).text_color(cx.theme().danger))
                .child(
                    Button::new("repair-connection")
                        .small()
                        .ghost()
                        .label(tr("更新凭据"))
                        .disabled(locked)
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.open_connection(Some(&slot), Some(&id), w, cx)
                        })),
                ),
        )
    }

    pub(super) fn connection_row(
        &self,
        slot: String,
        locked: bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let a = self.inputs.settings.as_ref()?.services.bound(&slot);
        if let Some(a) = a.filter(|a| a.complete()) {
            return self.auth_repair(a, locked, cx);
        }
        let id = a.map(|a| a.id.clone());
        Some(
            line().justify_end().child(
                Button::new("manage-connection")
                    .small()
                    .ghost()
                    .disabled(locked)
                    .label(if id.is_some() {
                        tr("管理连接")
                    } else {
                        tr("添加连接")
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.open_connection(Some(&slot), id.as_deref(), w, cx)
                    })),
            ),
        )
    }

    pub(super) fn open_local_files(
        &mut self,
        engine: LocalEngine,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remember(w, cx);
        self.services.tab = Tab::Local;
        self.services.local_engine = Some(engine);
        self.services.library = LocalLibrary::default();
        let _ = self
            .bus
            .try_send(Event::Inputs(Action::Navigate(Page::Services)));
        cx.notify();
    }
    fn account_links(
        &self,
        p: &Settings,
        a: &Account,
        i: usize,
        uses: Vec<(&'static str, Target)>,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mut row = line()
            .justify_start()
            .flex_wrap()
            .gap_1()
            .child(
                Icon::new(IconName::CornerDownRight)
                    .with_size(px(14.))
                    .text_color(cx.theme().muted_foreground),
            )
            .child(hint(
                cx,
                if uses.is_empty() {
                    tr("尚未使用")
                } else {
                    tr("当前用途")
                },
            ));
        let unused = uses.is_empty();
        for (j, (name, target)) in uses.into_iter().enumerate() {
            let title = match target {
                Target::Task(_) => format!("{name} · {}", tr("语言模型")),
                _ => name.to_owned(),
            };
            row = row.child(
                Button::new(format!("use-{i}-{j}"))
                    .ghost()
                    .small()
                    .disabled(locked)
                    .label(title)
                    .text_color(cx.theme().primary)
                    .on_click(cx.listener(move |s, _, w, cx| s.follow(target, w, cx))),
            );
        }
        if !unused || !a.complete() {
            return row;
        }
        let expanded = self.services.nav.assigning.as_ref() == Some(&a.id);
        let id = a.id.clone();
        let toggle = Button::new(format!("assign-{i}"))
            .small()
            .ghost()
            .disabled(locked)
            .label(if expanded {
                tr("取消")
            } else {
                tr("设置用途")
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                s.services.nav.assigning = (!expanded).then(|| id.clone());
                cx.notify();
            }));
        if expanded {
            let choices = routes::candidates(p, a);
            return div()
                .flex()
                .flex_col()
                .gap_2()
                .child(row.child(toggle))
                .child(line().justify_start().flex_wrap().gap_1().children(
                    choices.into_iter().enumerate().map(|(j, (title, choice))| {
                        Button::new(format!("assign-{i}-{j}"))
                            .small()
                            .label(title)
                            .disabled(locked)
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.suggest(choice.clone(), w, cx)),
                            )
                    }),
                ));
        }
        row.child(toggle)
    }

    pub(super) fn service_page(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let tab = self.services.tab;
        let tabs = line()
            .justify_start()
            .gap_1()
            .rounded(px(8.))
            .p(px(3.))
            .bg(cx.theme().group_box)
            .children(
                [
                    (tr("云服务"), IconName::Cloud, Tab::Cloud),
                    (tr("本地模型"), IconName::HardDrive, Tab::Local),
                    (tr("默认语言模型"), IconName::Sparkles, Tab::Model),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (title, icon, target))| {
                    Button::new(("service-tab", i))
                        .small()
                        .icon(icon)
                        .label(title)
                        .when(tab != target, |b| b.ghost())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.services.tab != target {
                                s.after_draft(w, cx, move |s, _, cx| {
                                    s.services.nav.scroll = ScrollHandle::new();
                                    s.services.nav.candidate = None;
                                    s.services.tab = target;
                                    cx.notify();
                                });
                            }
                        }))
                }),
            );
        let toolbar = line().flex_wrap().child(tabs).when(
            tab == Tab::Cloud && self.services.editor.is_none(),
            |row| {
                row.child(
                    Button::new("add-account")
                        .small()
                        .primary()
                        .icon(IconName::Plus)
                        .label(tr("添加连接"))
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.open_account(Account::new("llm:openai"), false, w, cx);
                        })),
                )
            },
        );
        let page = div().flex().flex_col().gap_4().child(toolbar);
        if tab == Tab::Model {
            return page.child(self.default_model_settings(locked, w, cx));
        }
        if tab == Tab::Local {
            return page.child(self.local_library(locked, w, cx));
        }
        let p = self.inputs.settings.as_ref().unwrap();
        if let Some(e) = &self.services.editor {
            let a = &e.account;
            let slot = a.slot.as_str();
            let mut body = section(cx).child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if e.saved {
                        product(slot)
                    } else {
                        tr("添加连接").to_owned()
                    }),
            );
            if !e.saved {
                body = body.child(line().child(tr("服务提供方")).child(picker(
                    "account-type".into(),
                    inputs::FIELD_WIDTH,
                    locked,
                    connection_options(slot),
                    provider_choice(slot).to_owned(),
                    |s, v, w, cx| s.open_account(Account::new(&v), false, w, cx),
                    cx,
                )));
                if VOLC_PRODUCTS.contains(&slot) {
                    body = body.child(line().child(tr("接入方式")).child(picker(
                        "volc-product".into(),
                        inputs::FIELD_WIDTH,
                        locked,
                        [VOLC_TTS, VOLC_ARK].map(|s| (volc_name(s).to_string(), s.to_string())),
                        slot.to_string(),
                        |s, v, w, cx| s.open_account(Account::new(&v), false, w, cx),
                        cx,
                    )));
                }
            } else {
                body = body.child(detail_row(cx, tr("关联用途"), usage(p, a, true)));
            }
            let row = |name: &'static str, f: &Entity<InputState>| {
                line().flex_wrap().child(name).child(
                    div().w(px(inputs::FIELD_WIDTH)).child(
                        input(f)
                            .id(if f == &e.resource {
                                "account-resource"
                            } else if f == &e.target {
                                "account-address"
                            } else if f == &e.name {
                                "account-name"
                            } else {
                                "account-project"
                            })
                            .disabled(locked),
                    ),
                )
            };
            let help = credential_url(a);
            let secret = |name: &'static str, second: bool| {
                line()
                    .flex_wrap()
                    .child(line().justify_start().gap_1().child(name).when_some(
                        help.filter(|_| !second),
                        |row, url| {
                            row.child(
                                Button::new("credential-help")
                                    .small()
                                    .ghost()
                                    .label(if a.auth_kind() == AuthKind::ApiKey {
                                        tr("获取 API Key ↗")
                                    } else {
                                        tr("获取凭据 ↗")
                                    })
                                    .text_color(cx.theme().primary)
                                    .on_click(move |_, _, cx| cx.open_url(url)),
                            )
                        },
                    ))
                    .child(div().w(px(inputs::FIELD_WIDTH)).child(
                        (if second { &e.secondary } else { &e.key }).input(
                            if second {
                                "account-secondary"
                            } else {
                                "account-key"
                            },
                            SecretKey::Connection(a.id.clone(), second),
                            locked,
                            cx,
                        ),
                    ))
            };
            body = body.child(row(tr("名称"), &e.name));
            if slot.starts_with("custom") {
                body = body.child(line().child(tr("API 类型")).child(picker(
                    "account-mode".into(),
                    inputs::FIELD_WIDTH,
                    locked,
                    ["chat_completions", "responses", "gemini"].map(|s| (s.into(), s.to_owned())),
                    e.resource.read(cx).value().to_string(),
                    |s, v, w, cx| {
                        if let Some(e) = &s.services.editor {
                            e.resource.update(cx, |r, cx| r.set_value(v, w, cx));
                        }
                    },
                    cx,
                )));
            } else if slot == "asr:assemblyai" {
                body = body.child(line().child(tr("服务地域")).child(picker(
                    "assemblyai-region".into(),
                    inputs::FIELD_WIDTH,
                    locked,
                    ["us", "eu"].map(|r| (r.to_uppercase(), r.to_owned())),
                    e.resource.read(cx).value().to_string(),
                    |s, v, w, cx| {
                        let e = s.services.editor.as_ref().unwrap();
                        if e.resource.read(cx).value().as_str() == v {
                            return;
                        }
                        let original = e.saved && v == e.account.access.resource;
                        e.resource.update(cx, |r, cx| r.set_value(v, w, cx));
                        e.key.reset(original && e.account.has_key, w, cx);
                    },
                    cx,
                )));
            } else if matches!(slot, "asr:google" | "tts:azure") {
                body = body.child(row(
                    if slot == "asr:google" {
                        "Location"
                    } else {
                        tr("服务地域")
                    },
                    &e.resource,
                ));
            }
            if slot == BAILIAN && !e.saved {
                body = body.child(
                    Button::new("gateway-options")
                        .ghost()
                        .small()
                        .label(tr("自定义网关"))
                        .on_click(cx.listener(|s, _, _, cx| {
                            let e = s.services.editor.as_mut().unwrap();
                            e.advanced = !e.advanced;
                            cx.notify();
                        })),
                );
                if e.advanced {
                    body = body.child(line().flex_wrap().children(
                        ["asr:qwen", "asr:funasr", "llm:qwen"].map(|route| {
                            Button::new(format!("gateway-{route}"))
                                .small()
                                .label(product(route))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    let mut account = Account::new(route);
                                    account.access.target.clear();
                                    s.open_account(account, false, w, cx);
                                }))
                        }),
                    ));
                }
            }
            if matches!(slot, BAILIAN | "asr:qwen" | "asr:funasr" | "llm:qwen") {
                use crate::asr::Region;
                let current = e.target.read(cx).value();
                use voicex_core::settings::services::BailianRegion;
                let region = match BailianRegion::from_target(slot, current.as_str()) {
                    Some(BailianRegion::Singapore) => Region::Singapore,
                    Some(BailianRegion::Beijing) => Region::Beijing,
                    None => Region::Custom,
                };
                body = body.child(
                    line().child(tr("服务地域")).child(picker(
                        "connection-region".into(),
                        inputs::FIELD_WIDTH,
                        locked,
                        region
                            .choices()
                            .into_iter()
                            .filter(|(_, r)| slot != BAILIAN || *r != Region::Custom)
                            .collect::<Vec<_>>(),
                        region,
                        |s, region, w, cx| {
                            let editor = s.services.editor.as_ref().unwrap();
                            if region == Region::Custom {
                                return;
                            }
                            let a = &editor.account;
                            let mut base = defaults(&a.slot).target;
                            if a.slot == BAILIAN && a.access.target.ends_with("/inference") {
                                base = base.replace("/realtime", "/inference");
                            }
                            let url = if region == Region::Singapore {
                                BailianRegion::Singapore.endpoint(&base)
                            } else {
                                base
                            };
                            if editor.target.read(cx).value().as_str() == url {
                                return;
                            }
                            let original = editor.saved && url == a.access.target;
                            editor.target.update(cx, |f, cx| f.set_value(url, w, cx));
                            editor.key.reset(original && a.has_key, w, cx);
                            editor.project.update(cx, |f, cx| {
                                f.set_value(
                                    if original {
                                        a.access.project.clone()
                                    } else {
                                        String::new()
                                    },
                                    w,
                                    cx,
                                )
                            });
                            cx.notify();
                        },
                        cx,
                    )),
                );
            }
            if custom_target(a) {
                body = body.child(row(tr("服务地址"), &e.target));
            } else if matches!(slot, "asr:openai" | "llm:openai") {
                let selected = e.target.read(cx).value().trim_end_matches('/').to_owned();
                let choices = llm::openai_base_urls().map(|url| {
                    let title = if url == llm::default_openai_base_url() {
                        tr("默认").to_owned()
                    } else {
                        url.trim_start_matches("https://")
                            .split('.')
                            .next()
                            .unwrap()
                            .to_ascii_uppercase()
                    };
                    (title, url.to_owned())
                });
                body = body.child(line().child(tr("服务地域")).child(picker(
                    "connection-region".into(),
                    inputs::FIELD_WIDTH,
                    locked,
                    choices,
                    selected,
                    |s, url, w, cx| {
                        let editor = s.services.editor.as_ref().unwrap();
                        let original = &editor.account.access.target;
                        let url = if url == original.trim_end_matches('/') {
                            original.clone()
                        } else {
                            url
                        };
                        if editor.target.read(cx).value().as_str() != url {
                            editor
                                .target
                                .update(cx, |field, cx| field.set_value(url, w, cx));
                        }
                    },
                    cx,
                )));
            }
            let (secondary, primary) = match a.auth_kind() {
                AuthKind::AppAccessKey => (Some("App ID"), "Access Token"),
                AuthKind::SecretPair => (Some("Secret ID"), "Secret Key"),
                AuthKind::GoogleServiceAccount => (None, tr("服务账号 JSON")),
                AuthKind::ApiKey => (None, "API Key"),
            };
            if let Some(title) = secondary {
                body = body.child(secret(title, true))
            }
            body = body.child(secret(primary, false));
            if matches!(slot, "asr:tencent" | "asr:google" | "asr:qwen" | BAILIAN) {
                body = body.child(row(
                    match slot {
                        "asr:tencent" => "App ID",
                        "asr:qwen" => tr("百炼业务空间 ID"),
                        BAILIAN => tr("业务空间 ID（可选）"),
                        _ => "Project ID",
                    },
                    &e.project,
                ));
            }
            let draft = e.draft(cx);
            let changed_target = e.saved && draft.destination_changed(a);
            let missing_key = changed_target
                && (draft.access.key.is_empty()
                    || (a.has_secondary && draft.access.secondary.is_empty()));
            if changed_target {
                let message = if slot == BAILIAN {
                    tr("切换地域后，请填写该地域的 API Key 和所需的业务空间 ID。")
                } else {
                    tr("服务地址已更改，请重新输入对应的密钥。")
                };
                body = body.child(hint(cx, message).text_color(cx.theme().warning));
            }
            if p.services.loses_bailian_tts(&draft) {
                body = body.child(
                    hint(
                        cx,
                        tr("新加坡地域暂不支持百炼朗读。保存后将解除朗读绑定，请另选朗读连接。"),
                    )
                    .text_color(cx.theme().warning),
                );
            }
            if slot == BAILIAN
                && draft.access.project.is_empty()
                && !a.access.project.is_empty()
                && p.services.bindings.get("asr:qwen") == Some(&a.id)
            {
                body = body.child(
                    hint(
                        cx,
                        tr("清空业务空间 ID 后，需要业务空间的识别模型将无法使用。"),
                    )
                    .text_color(cx.theme().warning),
                );
            }
            let cancel = Button::new("cancel-account")
                .small()
                .ghost()
                .label(tr("取消"))
                .disabled(locked)
                .on_click(cx.listener(|s, _, _, cx| {
                    if s.services
                        .editor
                        .as_mut()
                        .is_some_and(|e| e.confirm.take().is_some())
                    {
                        cx.notify();
                        return;
                    }
                    s.services.editor = None;
                    s.return_from_connection();
                    cx.notify();
                }));
            let action = |op: Commit, text: &'static str| {
                Button::new(match op {
                    Commit::Delete => "delete-account",
                    Commit::Save => "save-account",
                })
                .small()
                .disabled(locked || (op != Commit::Delete && missing_key))
                .label(text)
                .on_click(cx.listener(move |s, _, w, cx| s.commit_connection(op, w, cx)))
            };
            let mut footer = line()
                .mt_1()
                .pt_3()
                .border_t_1()
                .border_color(cx.theme().border)
                .flex_wrap();
            let mut right = line().justify_end().flex_shrink_0().child(cancel);
            if let Some(op) = e.confirm {
                let warning = if op == Commit::Delete {
                    if usage(p, a, true).is_empty() {
                        tr("确定删除这条连接？")
                    } else {
                        tr("删除后，关联功能需重新选择连接。")
                    }
                } else if slot == BAILIAN && !changed_target && draft.access.key.is_empty() {
                    tr("业务空间变更将应用到此连接，需重新选择该空间的识别词表。")
                } else {
                    tr("变更将应用到此连接的全部用途，请重新核对私有音色和词表。")
                };
                footer = footer.child(hint(cx, warning).flex_1().min_w_0());
                right = right.child(match op {
                    Commit::Delete => action(op, tr("确认删除")).danger(),
                    Commit::Save => action(op, tr("确认保存")).primary(),
                });
            } else {
                if e.saved {
                    footer = footer.child(
                        action(Commit::Delete, tr("删除连接"))
                            .ghost()
                            .icon(Icon::default().data(icons::TRASH).small())
                            .text_color(cx.theme().danger),
                    );
                }
                right = right.child(
                    action(Commit::Save, tr("保存"))
                        .primary()
                        .w(px(72.))
                        .justify_center(),
                );
            }
            return page.child(body.child(footer.child(right.ml_auto())));
        }
        let mut accounts = p
            .services
            .accounts
            .iter()
            .map(|a| (a, usage(p, a, false)))
            .collect::<Vec<_>>();
        accounts.sort_by_cached_key(|(a, _)| ProviderOrder::account(a));
        let mut cards = div().flex().flex_col().gap_3();
        // Official and custom Volcengine connections can belong to separate runs.
        let mut group: Option<Div> = None;
        let mut accounts = accounts.into_iter().enumerate().peekable();
        while let Some((i, (a, uses))) = accounts.next() {
            let volc = VOLC_PRODUCTS.contains(&a.slot.as_str());
            let next_volc = accounts
                .peek()
                .is_some_and(|(_, (next, _))| VOLC_PRODUCTS.contains(&next.slot.as_str()));
            let in_group = volc && (group.is_some() || next_volc);
            let account = a.clone();
            let name = label(a, &p.services);
            let title = line()
                .min_w_0()
                .max_w_full()
                .justify_start()
                .flex_wrap()
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if in_group {
                            name.trim_start_matches(&format!("{} · ", provider(&a.slot)))
                                .to_owned()
                        } else {
                            name.clone()
                        }),
                )
                .when(a.slot == BAILIAN, |d| {
                    d.child(
                        line()
                            .gap_1()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(Icon::new(IconName::MapPin).with_size(px(13.)))
                            .child(crate::asr::Region::from_url(&a.access.target).title()),
                    )
                })
                .when(a.complete(), |d| {
                    d.child(self.services.checks.status(a, cx))
                })
                .when(!a.complete(), |d| {
                    d.child(hint(cx, tr("缺少凭据")).text_color(cx.theme().warning))
                });
            let manage = Button::new(format!("account-{i}"))
                .small()
                .ghost()
                .icon(IconName::SlidersHorizontal)
                .label(tr("管理连接"))
                .accessibility_label(format!("{} · {name}", tr("管理连接")))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.open_account(account.clone(), true, w, cx);
                }));
            let slot = a.slot.clone();
            let manage = split_action(
                format!("manage-{i}"),
                manage,
                tr("添加另一条连接"),
                locked,
                cx,
                move |s, w, cx| {
                    let slot = if slot.starts_with("custom:") {
                        "custom"
                    } else {
                        &slot
                    };
                    s.open_account(Account::new(slot), false, w, cx);
                },
            );
            let actions = line()
                .gap_1()
                .when(checkable(a), |row| {
                    row.child(self.services.checks.check_button(a, locked, cx))
                })
                .child(manage);
            let header = line()
                .child(
                    line()
                        .flex_1()
                        .min_w_0()
                        .justify_start()
                        .gap_3()
                        .flex_wrap()
                        .child(title)
                        .child(self.services.checks.tags(a, cx)),
                )
                .child(actions.flex_shrink_0());
            let body = if in_group {
                div()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(cx.theme().border)
            } else {
                section(cx)
            }
            .py_3()
            .gap_3()
            .child(header)
            .child(self.account_links(p, a, i, uses, locked, cx));
            if in_group {
                let root = group.take().unwrap_or_else(|| {
                    section(cx).py_0().gap_0().child(
                        div()
                            .py_3()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr("火山引擎")),
                    )
                });
                if next_volc {
                    group = Some(root.child(body));
                } else {
                    cards = cards.child(root.child(body));
                }
            } else {
                cards = cards.child(body);
            }
        }
        page.child(cards)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicex_core::settings::AppSettings;
    #[cfg(feature = "settings-ui-tests")]
    #[gpui_kit::test]
    async fn adding_from_legacy_speech_only_offers_key_products(cx: &mut gpui_kit::TestAppContext) {
        use crate::shell::settings_tests::mount;
        use gpui_kit::test::TestWindowExt;
        let mut settings = AppSettings {
            asr_app_key: "app".into(),
            asr_access_key: "token".into(),
            ..Default::default()
        };
        settings.import_services();
        let (handle, shell, rx) = mount(cx, Page::Services, &settings);
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.within("manage-0").click("popup", cx);
            w.render_frame(cx);
            w.within("popup-menu").click(0usize, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| {
            for (slot, key) in [(VOLC_TTS, "down"), (VOLC_ARK, "up")] {
                w.render_frame(cx);
                let e = shell.read(cx).services.editor.as_ref().unwrap();
                assert_eq!(e.account.slot, slot);
                assert_eq!(e.name.read(cx).value().as_str(), volc_name(slot));
                assert!(e.draft(cx).name.is_empty());
                assert!(w.try_find("account-secondary-input").is_none());
                assert!(w.try_find("account-address").is_none());
                assert!(w.try_find("account-resource").is_none());
                w.click("volc-product", cx);
                w.press(key, cx);
                w.press("enter", cx);
            }
        })
        .unwrap();
        assert!(rx.is_empty());
    }

    #[test]
    fn add_connection_orders_english_provider_names_before_custom() {
        let entries = connection_options("llm:openai");
        let (custom, builtins) = entries.split_last().unwrap();
        assert_eq!(custom.1, "custom");
        assert_eq!(builtins[0].1, BAILIAN);
        assert!(
            builtins
                .iter()
                .map(|(name, _)| crate::i18n::english_text(name).to_ascii_lowercase())
                .is_sorted()
        );
    }

    #[test]
    fn built_in_products_offer_their_own_credential_help_and_validation() {
        for slot in ROUTES
            .iter()
            .copied()
            .filter(|s| !BAILIAN_ROUTES.contains(s))
            .chain([BAILIAN])
        {
            let a = Account::new(slot);
            assert!(
                credential_url(&a).is_some_and(|url| url.starts_with("https://")),
                "{slot}"
            );
            assert!(checkable(&a), "{slot}");
        }
        assert_eq!(
            credential_url(&Account::new(VOLC_TTS)),
            Some("https://console.volcengine.com/speech")
        );
        assert_eq!(
            credential_url(&Account::new(VOLC_ARK)),
            Some("https://console.volcengine.com/ark")
        );
        let mut gateway = Account::new(VOLC_ARK);
        gateway.access.target = "https://relay.invalid/api/v3".into();
        assert!(!checkable(&gateway));
        assert_eq!(credential_url(&gateway), None);
    }

    #[test]
    fn automatic_names_distinguish_keys_without_repeating_the_provider() {
        let mut registry = Services::default();
        let first = Account::new("llm:openai");
        registry.accounts.push(first.clone());
        let mut another = Account::new("llm:openai");
        assert_eq!(connection_name(&first, &registry), "OpenAI");
        assert_eq!(connection_name(&another, &registry), "OpenAI · 2");
        another.name = "OpenAI 工作".into();
        assert_eq!(label(&another, &registry), "OpenAI 工作");
        let mut gateway = Account::new(VOLC_ARK);
        assert!(!custom_target(&gateway));
        gateway.access.target = "https://example.invalid/v3".into();
        assert!(custom_target(&gateway));
    }

    #[test]
    fn list_summarizes_only_current_choices_and_hides_url_names() {
        let mut s = AppSettings {
            asr_provider_type: "qwen".into(),
            tts_provider_type: "edge".into(),
            llm_provider_type: "qwen".into(),
            qwen_asr_api_key: "same".into(),
            funasr_api_key: "same".into(),
            llm_qwen_api_key: "same".into(),
            aliyun_tts_api_key: "same".into(),
            ..Default::default()
        };
        s.import_services();
        s.services.pin(Task::Translate, Some(s.default_model()));
        let p = Settings::try_from(&s).unwrap();
        let a = p.services.bound("asr:qwen").unwrap();
        assert_eq!(
            usage(&p, a, false),
            [
                (tr("语音识别"), Target::Recognition),
                (tr("默认语言模型"), Target::DefaultModel),
                (task_name(Task::Translate), Target::Task(Task::Translate))
            ]
        );
        assert!(usage(&p, a, true).contains(&(tr("朗读声音"), Target::Voice)));
        let mut old = Account::new("custom:one");
        old.name = "https://example.invalid/v1".into();
        assert_eq!(label(&old, &p.services), tr("自定义接口"));
    }
}
