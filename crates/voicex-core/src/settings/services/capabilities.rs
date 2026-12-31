//! A connection owns its credential and scope. Adapter routes describe how to
//! use it. Model discovery can refine those capabilities, never grant a route.
use super::{Access, Account, ROUTES, SHARED, Services, defaults};

pub const BAILIAN: &str = "bailian";
pub const BAILIAN_ROUTES: [&str; 4] = ["asr:qwen", "asr:funasr", "llm:qwen", "tts:aliyun"];

// Provider identity groups products for presentation only. Never use the
// group to authorize a credential for another API.
pub fn provider_id(route: &str) -> &str {
    match route {
        r if r.starts_with("custom:") => "custom",
        "asr:google" | "asr:gemini" | "llm:gemini" | "tts:gemini" => "google",
        r if BAILIAN_ROUTES.contains(&r) => BAILIAN,
        _ => route.split_once(':').map_or(route, |(_, id)| id),
    }
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub enum Capability {
    Asr,
    Llm,
    Tts,
}
impl Capability {
    pub const ALL: [Self; 3] = [Self::Asr, Self::Llm, Self::Tts];
    pub fn label(self) -> &'static str {
        match self {
            Self::Asr => "ASR",
            Self::Llm => "LLM",
            Self::Tts => "TTS",
        }
    }
    pub fn of(route: &str) -> Option<Self> {
        match route.split_once(':')?.0 {
            "asr" => Some(Self::Asr),
            "llm" | "custom" => Some(Self::Llm),
            "tts" => Some(Self::Tts),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthKind {
    ApiKey,
    GoogleServiceAccount,
    AppAccessKey,
    SecretPair,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BailianRegion {
    Beijing,
    Singapore,
}
impl BailianRegion {
    pub fn from_target(route: &str, url: &str) -> Option<Self> {
        if route == "tts:aliyun" {
            return url.is_empty().then_some(Self::Beijing);
        }
        if !BAILIAN_ROUTES.contains(&route) && route != BAILIAN {
            return None;
        }
        let expected = defaults(route).target;
        for region in [Self::Beijing, Self::Singapore] {
            let base = region.endpoint(&expected);
            if url == base
                || (matches!(route, "asr:qwen" | BAILIAN)
                    && url == base.replace("/realtime", "/inference"))
            {
                return Some(region);
            }
        }
        None
    }
    pub fn endpoint(self, url: &str) -> String {
        match self {
            Self::Beijing => url.into(),
            Self::Singapore => url.replace("dashscope.", "dashscope-intl."),
        }
    }
}
pub fn valid_workspace(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
impl Account {
    pub fn auth_kind(&self) -> AuthKind {
        match self.slot.as_str() {
            "asr:google" => AuthKind::GoogleServiceAccount,
            "asr:volcengine" => AuthKind::AppAccessKey,
            "asr:tencent" => AuthKind::SecretPair,
            _ => AuthKind::ApiKey,
        }
    }
    pub fn capabilities(&self) -> Vec<Capability> {
        if self.slot.starts_with("custom:") {
            return vec![Capability::Llm];
        }
        Capability::ALL
            .into_iter()
            .filter(|&c| {
                ROUTES
                    .iter()
                    .chain(SHARED)
                    .any(|&slot| Capability::of(slot) == Some(c) && self.supports(slot))
            })
            .collect()
    }
    pub fn bailian_region(&self) -> Option<BailianRegion> {
        BailianRegion::from_target(&self.slot, &self.access.target)
    }
    pub(super) fn bailian_access(&self, route: &str) -> Option<Access> {
        if !BAILIAN_ROUTES.contains(&route) {
            return None;
        }
        let region = self.bailian_region()?;
        if route == "tts:aliyun" && region != BailianRegion::Beijing {
            return None;
        }
        if route == "asr:qwen" && matches!(self.slot.as_str(), BAILIAN | "asr:qwen") {
            return Some(self.access.clone());
        }
        let mut access = defaults(route);
        access.target = region.endpoint(&access.target);
        access.key = self.access.key.clone();
        Some(access)
    }
}
impl Services {
    // Only run during import. Never merge connections on a normal edit.
    // V2 sometimes split the same legacy Key because just one route had a
    // workspace or used the Qwen Audio /inference variant of the Beijing URL.
    pub(crate) fn upgrade_bailian(&mut self) {
        let mut old = Vec::new();
        for a in &mut self.accounts {
            if a.slot == BAILIAN {
                continue;
            }
            let Some(region) = a.bailian_region() else {
                continue;
            };
            if !a.access.project.is_empty() && !valid_workspace(&a.access.project) {
                continue;
            }
            if a.slot != "asr:qwen" {
                a.access.target = region.endpoint(&defaults(BAILIAN).target);
            }
            old.push((a.id.clone(), a.slot.clone()));
            a.slot = BAILIAN.into();
        }
        if old.is_empty() {
            return;
        }
        self.revision += 1;
        for (id, _) in &old {
            let Some(a) = self.get(id) else { continue };
            if a.access.key.trim().is_empty() || !a.name.is_empty() {
                continue;
            }
            let group = old
                .iter()
                .filter(|(other, _)| {
                    self.get(other).is_some_and(|b| {
                        b.name.is_empty()
                            && b.access.key == a.access.key
                            && b.bailian_region() == a.bailian_region()
                    })
                })
                .collect::<Vec<_>>();
            if group.len() < 2 || group[0].0 != *id {
                continue;
            }
            let mut roots = std::collections::BTreeSet::new();
            let spaces = group
                .iter()
                .filter_map(|(k, _)| self.get(k))
                .map(|a| a.access.project.as_str())
                .filter(|v| !v.is_empty())
                .collect::<std::collections::BTreeSet<_>>();
            if spaces.len() > 1 || group.iter().any(|(_, root)| !roots.insert(root)) {
                continue;
            }
            // Prefer the original ASR identity and preserve its exact protocol.
            let keep = group
                .iter()
                .find(|(_, r)| r == "asr:qwen")
                .unwrap_or(&group[0])
                .0
                .clone();
            let member = |key: &str| group.iter().any(|(k, _)| k == key);
            // Two histories for the same model or slot may contain different
            // preferences. Leave ambiguous, manually configured pairs alone.
            let mut seen = std::collections::BTreeSet::new();
            if self
                .preferences
                .keys()
                .filter_map(|k| k.split_once('/'))
                .any(|(route, k)| member(k) && !seen.insert(route))
            {
                continue;
            }
            let mut models = std::collections::BTreeSet::new();
            if self
                .memory
                .iter()
                .any(|(t, m)| member(&m.account) && !models.insert((*t, &m.provider, &m.model)))
            {
                continue;
            }
            let project = spaces.into_iter().next().unwrap_or_default().to_owned();
            for k in self.bindings.values_mut().filter(|k| member(k)) {
                k.clone_from(&keep)
            }
            for model in self
                .tasks
                .values_mut()
                .chain(self.memory.iter_mut().map(|(_, m)| m))
            {
                if member(&model.account) {
                    model.account.clone_from(&keep)
                }
            }
            self.preferences = std::mem::take(&mut self.preferences)
                .into_iter()
                .map(|(key, v)| {
                    if let Some((route, k)) = key.split_once('/')
                        && member(k)
                    {
                        (format!("{route}/{keep}"), v)
                    } else {
                        (key, v)
                    }
                })
                .collect();
            self.accounts.retain(|a| !member(&a.id) || a.id == keep);
            let kept = self.accounts.iter_mut().find(|v| v.id == keep).unwrap();
            kept.access.project = project;
            kept.revision += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::AppSettings;
    #[test]
    fn one_key_import_is_scoped_and_never_gives_gateways_other_routes() {
        let mut s = AppSettings {
            llm_qwen_api_key: "shared".into(),
            qwen_asr_api_key: "shared".into(),
            funasr_api_key: "shared".into(),
            aliyun_tts_api_key: "shared".into(),
            qwen_asr_workspace_id: "workspace".into(),
            ..Default::default()
        };
        s.import_services();
        assert_eq!(s.services.accounts.len(), 1);
        let a = &s.services.accounts[0];
        assert_eq!(a.capabilities(), Capability::ALL);
        assert_eq!(a.for_slot("asr:qwen").unwrap().project, "workspace");
        assert!(a.for_slot("llm:qwen").unwrap().project.is_empty());
        let mut other = Account::new("llm:qwen");
        other.access.key = "shared".into();
        other.access.target = "https://relay.example/v1".into();
        assert_eq!(other.capabilities(), vec![Capability::Llm]);
        let mut sg = Account::new("asr:qwen");
        sg.access.key = "shared".into();
        sg.access.target = BailianRegion::Singapore.endpoint(&sg.access.target);
        let mut services = Services {
            accounts: vec![other, sg, a.clone()],
            ..Default::default()
        };
        services.upgrade_bailian();
        assert_eq!(services.accounts.len(), 3);
        assert!(!services.accounts[1].supports("tts:aliyun"));
    }
}
