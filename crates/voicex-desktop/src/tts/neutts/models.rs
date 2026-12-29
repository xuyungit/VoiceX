use crate::asr::{
    model_download::{copy_verified, corrupt},
    model_manager::{Catalog, FileRange, LocalModel, ModelFile, ModelInfo, ModelManager, Status},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Seek, SeekFrom},
    path::Path,
    sync::OnceLock,
};
use tokio_util::sync::CancellationToken;
use voicex_core::settings::AppSettings;

pub const RUNTIME: &str = "runtime";
pub const BASE: &str = "mini-1";
pub const DICTIONARY: &str = "ja-dict";
pub type Models = ModelManager<Package>;
pub type Inventory = Status<Source>;
static MODELS: OnceLock<Models> = OnceLock::new();
pub fn register(manager: Models) -> Result<(), String> {
    MODELS
        .set(manager)
        .map_err(|_| "NeuTTS is already initialized".to_string())
}
pub fn models() -> Result<&'static Models, String> {
    MODELS
        .get()
        .ok_or_else(|| "NeuTTS is not initialized".into())
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    #[default]
    Direct,
    Mirror,
}
#[derive(Clone, Deserialize)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub female: bool,
}
#[derive(Clone, Deserialize)]
pub struct Package {
    pub id: String,
    label: String,
    revision: String,
    url: String,
    #[serde(default)]
    pub voices: Vec<Voice>,
    files: Vec<ModelFile>,
    #[serde(skip)]
    installed: Vec<ModelFile>,
    #[serde(skip)]
    blocks: Vec<Block>,
}

#[derive(Deserialize)]
struct Wheel {
    version: String,
    url: String,
    bytes: u64,
    runtime: Vec<Block>,
    words: Block,
    chinese: Block,
}

#[derive(Clone, Deserialize)]
struct Block {
    #[serde(flatten)]
    download: ModelFile,
    start: u64,
    members: Vec<Member>,
}

#[derive(Clone, Deserialize)]
struct Member {
    offset: u64,
    #[serde(flatten)]
    file: ModelFile,
}

impl Wheel {
    fn catalog(self) -> Catalog<Package> {
        let mut catalog: Catalog<Package> = serde_json::from_str(include_str!(
            "../../../../../assets/config/reading/neutts.json"
        ))
        .expect("NeuTTS catalogue");
        assert_eq!(catalog.engine.version, self.version);
        let plugin = catalog.models.iter_mut().find(|p| p.id == RUNTIME).unwrap();
        let platform = if cfg!(windows) {
            "Windows x64"
        } else {
            "macOS arm64"
        };
        plugin.label = format!("{platform} · {}", self.version);
        plugin.blocks = self.runtime;
        plugin.blocks.push(self.words.clone());
        let zh = catalog.models.iter_mut().find(|p| p.id == "zh").unwrap();
        zh.blocks.push(self.chinese);
        // The C frontend expects the word lists in the same directory as
        // each optional dictionary. Each package remains independently removable.
        for p in &mut catalog.models {
            if matches!(p.id.as_str(), "zh" | DICTIONARY) {
                p.blocks.push(self.words.clone())
            }
            if p.blocks.is_empty() {
                continue;
            }
            p.installed = p.files.clone();
            for block in &p.blocks {
                let mut file = block.download.clone();
                file.range = Some(FileRange {
                    url: self.url.clone(),
                    start: block.start,
                    total: self.bytes,
                });
                p.revision.push_str(&file.sha256[..16]);
                p.files.push(file);
                p.installed
                    .extend(block.members.iter().map(|m| m.file.clone()));
            }
        }
        catalog
    }
}

impl Block {
    // Extract only the listed DEFLATE members of the checksum-verified byte
    // range. All paths and offsets come from the application, never the server.
    fn extract(&self, stage: &Path, cancel: &CancellationToken) -> io::Result<()> {
        let mut archive = File::open(stage.join(&self.download.name))?;
        for member in &self.members {
            let dest = stage.join(&member.file.name);
            fs::create_dir_all(dest.parent().unwrap())?;
            archive.seek(SeekFrom::Start(member.offset))?;
            let decoder = flate2::read::DeflateDecoder::new(io::BufReader::new(&mut archive));
            let mut tmp = tempfile::NamedTempFile::new_in(stage)?;
            copy_verified(&member.file, decoder, &mut tmp, cancel)?;
            tmp.persist(dest)?;
        }
        Ok(())
    }
}

pub fn packages() -> &'static [Package] {
    &Package::catalog().models
}
pub fn voices() -> impl Iterator<Item = (&'static str, &'static Voice)> {
    packages()
        .iter()
        .flat_map(|p| p.voices.iter().map(move |v| (p.id.as_str(), v)))
}
pub fn voice(id: &str) -> Result<(&'static str, &'static Voice), String> {
    voices()
        .find(|(_, v)| v.id == id)
        .ok_or_else(|| "Unknown NeuTTS voice".into())
}
pub fn bilingual(lang: &str) -> bool {
    matches!(lang, "zh" | "ja" | "ko")
}
pub fn supported() -> bool {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        return is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("fma")
            && is_x86_feature_detected!("f16c");
    }
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    cfg!(all(target_os = "macos", target_arch = "aarch64"))
}

impl LocalModel for Package {
    type Source = Source;
    const EVENT: &'static str = "neutts";
    const PREFERENCE_ERROR: &'static str = "Invalid NeuTTS download source";
    fn catalog() -> &'static Catalog<Self> {
        static C: OnceLock<Catalog<Package>> = OnceLock::new();
        C.get_or_init(|| {
            #[cfg(windows)]
            let json = include_str!("../../../../../assets/config/reading/neutts-windows-x64.json");
            #[cfg(not(windows))]
            let json = include_str!("../../../../../assets/config/reading/neutts-macos-arm64.json");
            serde_json::from_str::<Wheel>(json)
                .expect("NeuTTS platform files")
                .catalog()
        })
    }
    fn supported() -> bool {
        supported()
    }
    fn engine_available(_: &Path) -> bool {
        // The engine is itself a downloadable package.
        true
    }
    fn info(&self) -> ModelInfo<'_> {
        ModelInfo {
            id: &self.id,
            label: &self.label,
            revision: &self.revision,
            files: &self.files,
        }
    }
    fn installed_files(&self) -> &[ModelFile] {
        if self.installed.is_empty() {
            &self.files
        } else {
            &self.installed
        }
    }
    fn required_space(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum::<u64>()
            + self
                .blocks
                .iter()
                .flat_map(|b| &b.members)
                .map(|m| m.file.bytes)
                .sum::<u64>()
            + if self.id == BASE {
                100 * 1024 * 1024
            } else {
                1024 * 1024
            }
    }
    fn url(&self, source: Source, file: &ModelFile) -> String {
        if let Some(range) = &file.range {
            return range.url.clone();
        }
        let url = format!("{}{}", self.url, file.name);
        match source {
            Source::Direct => url,
            Source::Mirror => url.replacen("https://huggingface.co/", "https://hf-mirror.com/", 1),
        }
    }
    fn prepare_install(&self, stage: &Path, cancel: &CancellationToken) -> Result<(), String> {
        for block in &self.blocks {
            block.extract(stage, cancel).map_err(|e| match e.kind() {
                io::ErrorKind::InvalidData => corrupt(e),
                _ => e.to_string(),
            })?;
        }
        for block in &self.blocks {
            fs::remove_file(stage.join(&block.download.name)).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub main: String,
    pub english: String,
    pub dual: bool,
}
impl Selection {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            main: s.neutts_voice.clone(),
            english: s.neutts_english_voice.clone(),
            dual: s.neutts_dual,
        }
    }
    pub fn language(&self) -> Result<&'static str, String> {
        Ok(voice(&self.main)?.0)
    }
    pub fn dual_active(&self) -> bool {
        self.dual && self.language().is_ok_and(bilingual)
    }
    pub fn required(&self) -> Result<Vec<&'static str>, String> {
        let lang = self.language()?;
        let mut packages = vec![RUNTIME, BASE, lang];
        if lang == "ja" {
            packages.push(DICTIONARY)
        }
        if self.dual_active() {
            if voice(&self.english)?.0 != "en" {
                return Err("Select an English voice".into());
            }
            packages.push("en")
        }
        Ok(packages)
    }
    pub fn check(&self, manager: &Models) -> Result<(), String> {
        for id in self.required()? {
            manager.check_ready(id)?;
        }
        Ok(())
    }
    pub fn for_target(&mut self, target: &str, selected: Option<&str>) -> Result<(), String> {
        let code = target.split(['-', '_']).next().unwrap_or_default();
        if let Some(id) = selected.filter(|id| voice(id).is_ok_and(|(l, _)| l == code)) {
            self.main = id.into();
        } else if self.language()? != code {
            self.main = if code == "en" {
                self.english.clone()
            } else {
                voices()
                    .find(|(l, _)| *l == code)
                    .ok_or("Unsupported NeuTTS target language")?
                    .1
                    .id
                    .clone()
            };
        }
        if self.language()? != code {
            return Err("Incompatible NeuTTS voice".into());
        }
        Ok(())
    }
    pub fn preview(&self) -> &'static str {
        match (self.language().unwrap_or_default(), self.dual_active()) {
            ("zh", true) => "打开 Settings，选择 Text to Speech，然后按 Esc 停止朗读。",
            ("zh", false) => "你好，这是一段语音合成测试。",
            ("ja", true) => "Settings を開いて、Text to Speech を選択してください。",
            ("ja", false) => "こんにちは。会議は明日の午後三時です。",
            ("ko", true) => "Settings 메뉴를 열어 주세요. Please check the microphone.",
            ("ko", false) => "안녕하세요. 내일 오후 세 시에 회의가 있습니다.",
            ("fr", _) => "Bonjour. La réunion est prévue demain à quinze heures.",
            ("de", _) => "Guten Morgen. Die Besprechung ist morgen um drei Uhr.",
            ("es", _) => "Buenos días. La reunión es mañana a las tres.",
            ("it", _) => "Buongiorno. La riunione è domani alle tre.",
            ("pt", _) => "Bom dia. A reunião será amanhã às três.",
            _ => "Good morning. Please bring the latest report to the meeting.",
        }
    }
}

static OPERATIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The full uninstall includes partial packages. Keep the user's provider
/// preference: an offline reader must not silently turn into an online one.
pub fn remove(manager: &Models, id: Option<&str>) -> Result<(), String> {
    let _operation = OPERATIONS.try_lock().map_err(|_| "download_in_progress")?;
    super::release()?;
    if let Some(id) = id {
        return manager.remove(id, false);
    }
    for p in packages().iter().rev() {
        manager.remove(&p.id, false)?;
    }
    Ok(())
}

pub async fn install(ids: Vec<&'static str>, source: Source, restart: bool) -> Result<(), String> {
    let _operation = OPERATIONS.try_lock().map_err(|_| "download_in_progress")?;
    let manager = models()?;
    for id in ids {
        if manager.check_ready(id).is_err() {
            manager.install(id, source, restart).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_chinese_pack_installs_the_pronunciation_table() {
        for p in packages() {
            let has_file = |name: &str| p.installed_files().iter().any(|file| file.name == name);
            assert_eq!(has_file("zh_g2p.bin"), p.id == "zh");
            assert_eq!(has_file("neutts.dll"), cfg!(windows) && p.id == RUNTIME);
            assert_eq!(
                has_file("libneutts.dylib"),
                !cfg!(windows) && p.id == RUNTIME
            );
        }
    }

    #[test]
    fn english_is_only_a_second_voice_for_east_asian_presets() {
        let mut sel = Selection::from_settings(&AppSettings::default());
        assert_eq!(sel.required().unwrap(), [RUNTIME, BASE, "zh", "en"]);
        sel.for_target("ja", Some("kenji")).unwrap();
        assert_eq!(sel.main, "kenji");
        assert_eq!(
            sel.required().unwrap(),
            [RUNTIME, BASE, "ja", DICTIONARY, "en"]
        );
        sel.dual = false;
        assert_eq!(sel.required().unwrap(), [RUNTIME, BASE, "ja", DICTIONARY]);
        sel.dual = true;
        sel.for_target("de-DE", Some("kenji")).unwrap();
        assert_eq!(sel.required().unwrap(), [RUNTIME, BASE, "de"]);
        assert!(sel.for_target("ru", None).is_err());
    }
}
