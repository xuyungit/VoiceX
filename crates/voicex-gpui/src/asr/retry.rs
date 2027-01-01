//! Resolve history choices once when opening the dialog. Only the connection ID
//! and model selection cross back to the UI, never projected credentials.
use super::{
    providers::{Engine, Kind, Profile},
    *,
};
use crate::history_task::{Choices, Provider};
use crate::shell::services::ProviderOrder;
use voicex_core::settings::services::volc_official;

#[derive(Clone)]
pub struct Selection {
    pub service: Service,
    pub account: Option<String>,
    pub model: String,
    pub batch: bool,
}

impl Selection {
    pub fn apply(&self, s: &mut AppSettings) -> Result<(), String> {
        if let Some(slot) = connection_slot(self.service) {
            let id = self.account.as_deref().ok_or(tr("未连接"))?;
            if !s
                .services
                .get(id)
                .is_some_and(|a| a.complete() && a.supports(&slot))
            {
                return Err(tr("所选服务不可用").into());
            }
            s.bind(&slot, id)?;
        }
        s.asr_provider_type = self.service.id().into();
        let mode = if self.batch { "batch" } else { "realtime" };
        match self.service {
            Service::Volcengine => s.asr_resource_id.clone_from(&self.model),
            Service::Qwen => {
                s.qwen_asr_recognition_mode = mode.into();
                s.qwen_asr_post_recording_refine = false;
                if self.batch {
                    s.qwen_asr_batch_model.clone_from(&self.model);
                } else {
                    s.qwen_asr_model.clone_from(&self.model);
                    s.qwen_asr_ws_url = Region::from_url(&s.qwen_asr_ws_url)
                        .model_endpoint(&self.model, &s.qwen_asr_ws_url);
                }
            }
            Service::Provider(Engine::Coli) => {
                s.coli_realtime = false;
                s.coli_final_refinement_mode.clone_from(&self.model);
            }
            Service::Provider(engine) => {
                // A deliberate single-model retry must not turn back into the
                // saved final pass when into_history_retry runs.
                for f in engine.fields() {
                    f.apply_retry(s, mode, &self.model)?;
                }
            }
            Service::Local => s.transcribe_local_model.clone_from(&self.model),
        }
        providers::validate_shared_key(s)
    }
}

pub fn choices(s: &AppSettings) -> Result<Choices<Selection>, String> {
    let mut groups = Vec::new();
    let current = Route::resolve(s).0.service();
    let current_account = connection_slot(current).and_then(|slot| s.services.bindings.get(&slot));
    for a in s.services.accounts.iter().filter(|a| a.complete()) {
        let mut group = Provider {
            label: crate::shell::services::label(a, &s.services),
            models: vec![],
            selected: None,
        };
        for service in Service::all() {
            let Some(slot) = connection_slot(service).filter(|slot| a.supports(slot)) else {
                continue;
            };
            let mut view = s.clone();
            view.bind(&slot, &a.id)?;
            view.asr_provider_type = service.id().into();
            let preferred = if current_account == Some(&a.id) {
                service == current
            } else {
                group.models.is_empty() || s.services.bindings.get(&slot) == Some(&a.id)
            };
            group.extend(&view, service, Some(&a.id), preferred);
        }
        if !group.models.is_empty() {
            groups.push((
                ProviderOrder::account(a),
                current_account == Some(&a.id),
                group,
            ));
        }
    }
    for service in Service::all().filter(|v| v.local()) {
        let mut view = s.clone();
        view.asr_provider_type = service.id().into();
        let mut group = Provider {
            label: service.label().into(),
            models: vec![],
            selected: None,
        };
        group.extend(&view, service, None, true);
        if !group.models.is_empty() {
            let active = current == service
                || current == Service::Local && service == Service::Provider(Engine::Transcribe);
            groups.push((ProviderOrder::named(service.label()), active, group));
        }
    }
    Ok(Choices::ordered(groups))
}

impl Provider<Selection> {
    fn extend(
        &mut self,
        s: &AppSettings,
        service: Service,
        account: Option<&String>,
        preferred: bool,
    ) {
        let cfg = AsrConfig::from(s).into_history_retry();
        let mut add = |label: String, id: &str, batch: bool, selected: bool| {
            if preferred && selected {
                self.selected = Some(self.models.len());
            }
            self.models.push((
                label,
                Selection {
                    service,
                    account: account.cloned(),
                    model: id.into(),
                    batch,
                },
            ));
        };
        match service {
            Service::Volcengine => {
                for (label, id) in volcengine::models(&s.asr_resource_id) {
                    let current = id == s.asr_resource_id;
                    if current || volc_official(&s.asr_ws_url) {
                        add(label, &id, cfg.is_batch(), current);
                    }
                }
            }
            Service::Qwen => {
                let workspace = funasr_client::qwen_inference_ws_url(
                    &s.qwen_asr_ws_url,
                    &s.qwen_asr_workspace_id,
                )
                .is_ok();
                for (batch, current) in [(true, &cfg.qwen_batch_model), (false, &cfg.qwen_model)] {
                    let mode = if batch { "batch" } else { "realtime" };
                    let mut options = models::choices("qwen", mode)
                        .map(|id| (id.to_owned(), id.to_owned()))
                        .collect();
                    include_saved(&mut options, current, "qwen", mode);
                    for (label, id) in options {
                        let requires = if batch {
                            needs_workspace(&id)
                        } else {
                            inference(&id)
                        };
                        if requires && !workspace {
                            continue;
                        }
                        add(label, &id, batch, cfg.is_batch() == batch && &id == current);
                    }
                }
            }
            Service::Provider(Engine::Coli) => {
                let status = coli_client::probe_coli_status(
                    Some(&s.coli_command_path),
                    Some(&s.coli_sensevoice_model_path),
                );
                if status.available {
                    let whisper = s.coli_final_refinement_mode == "whisper";
                    if status.sensevoice_installed {
                        add("SenseVoice".into(), "sensevoice", true, !whisper);
                    }
                    if status.whisper_installed {
                        add("Whisper".into(), "whisper", true, whisper);
                    }
                }
            }
            Service::Provider(engine) => {
                engine_choices(engine, s, &cfg, add);
            }
            Service::Local => unreachable!(),
        }
    }
}

// Keep valid manual IDs and previously saved hidden models on their own connection.
fn include_saved(options: &mut Vec<(String, String)>, current: &str, provider: &str, mode: &str) {
    if !options.iter().any(|(_, id)| id == current)
        && models::validate_model(provider, current, mode).is_ok()
    {
        options.push((current.to_owned(), current.to_owned()));
    }
}

fn engine_choices(
    engine: Engine,
    s: &AppSettings,
    cfg: &AsrConfig,
    mut add: impl FnMut(String, &str, bool, bool),
) {
    let mut fields = engine
        .fields()
        .iter()
        .filter_map(|f| f.retry_model())
        .peekable();
    if fields.peek().is_none() {
        if (!engine.managed() || cfg.validate_for_recognition(AsrPhase::Finalizing).is_ok())
            && let Some(label) = model_name::ModelName::asr_model_from_config(cfg)
        {
            add(label, "", cfg.is_batch(), true);
        }
        return;
    }
    let profile = Profile::read(engine, s);
    for (field, provider, mode) in fields {
        let current = if engine == Engine::OpenAI {
            &cfg.openai_asr_model
        } else {
            &profile.values[field]
        };
        let modes: &[&str] = if mode == "auto" {
            &["batch", "realtime"]
        } else {
            &[mode]
        };
        for &mode in modes {
            let batch = mode == "batch";
            let mut options = profile.choices(Kind::Model(provider, mode));
            if !engine.local() && batch == cfg.is_batch() && cfg.validate_model_selection().is_ok()
            {
                include_saved(&mut options, current, provider, mode);
            }
            for (mut label, id) in options {
                let ready = match engine {
                    Engine::Transcribe => transcribe_models::TranscribeModels::global()
                        .is_ok_and(|m| m.check_ready(&id).is_ok()),
                    Engine::TinyAsr => tiny_asr::check_ready(&id).is_ok(),
                    Engine::QwenLocal => managed_models::ManagedModels::global()
                        .is_ok_and(|m| m.check_ready(&id).is_ok()),
                    Engine::Cohere => providers::cohere_languages(&id)
                        .is_none_or(|langs| langs.iter().any(|(v, _)| *v == s.cohere_language)),
                    _ => true,
                };
                if !ready {
                    continue;
                }
                if engine == Engine::OpenAI {
                    label = format!(
                        "{id} · {}",
                        if batch {
                            tr("录完识别")
                        } else {
                            tr("实时识别")
                        }
                    );
                }
                add(label, &id, batch, batch == cfg.is_batch() && &id == current);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicex_core::settings::services::Account;

    #[test]
    fn retry_restores_the_selected_account_and_only_uses_its_chosen_model() {
        let mut s = AppSettings {
            openai_asr_api_key: "first".into(),
            asr_provider_type: "openai".into(),
            ..Default::default()
        };
        s.import_services();
        let first = s.services.bindings["asr:openai"].clone();
        let mut other = Account::new("asr:openai");
        other.access.key = "second".into();
        other.name = "Other".into();
        s.save_account(other.clone()).unwrap();
        s.bind("asr:openai", &other.id).unwrap();
        s.openai_asr_mode = "realtime".into();
        s.openai_asr_post_recording_refine = "batch_refine".into();
        s.openai_asr_refine_model = "custom-file-model".into();
        s.bind("asr:openai", &first).unwrap();
        let menu = choices(&s).unwrap();
        assert_eq!(menu.current().unwrap().account.as_ref(), Some(&first));
        let group = menu
            .providers
            .iter()
            .find(|p| p.label.contains("Other"))
            .unwrap();
        assert_eq!(
            group.models[group.selected.unwrap()].1.model,
            "custom-file-model"
        );
        let live = group.models.iter().find(|(_, m)| !m.batch).unwrap();
        let mut view = s.clone();
        live.1.apply(&mut view).unwrap();
        let cfg = AsrConfig::from(&view).into_history_retry();
        assert!(!cfg.is_batch());
        assert_eq!(cfg.openai_asr_model, live.1.model);
        assert_eq!(cfg.openai_asr_api_key, "second");
        assert_eq!(s.openai_asr_api_key, "first");
        s.remove_account(&other.id, true).unwrap();
        assert!(live.1.apply(&mut s).is_err());
    }

    #[test]
    fn bailian_groups_both_adapters_and_respects_workspace_scope() {
        let mut s = AppSettings {
            qwen_asr_api_key: "fixture".into(),
            asr_provider_type: "qwen".into(),
            qwen_asr_recognition_mode: "batch".into(),
            qwen_asr_batch_model: "qwen3-asr-flash".into(),
            ..Default::default()
        };
        s.import_services();
        let options = choices(&s).unwrap();
        assert_eq!(options.current().unwrap().model, "qwen3-asr-flash");
        let p = &options.providers[options.selected.unwrap()];
        assert!(p.models.iter().all(|(_, m)| m.service != Service::Qwen
            || !(if m.batch {
                needs_workspace(&m.model)
            } else {
                inference(&m.model)
            })));
        let fun = p
            .models
            .iter()
            .find(|(_, m)| m.service == Service::Provider(Engine::Fun))
            .unwrap();
        fun.1.apply(&mut s).unwrap();
        assert_eq!(s.asr_provider_type, "funasr");
        assert_eq!(s.funasr_api_key, "fixture");
    }
}
