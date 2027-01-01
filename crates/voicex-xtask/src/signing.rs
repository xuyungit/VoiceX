use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign::{KeyAlgorithm, KeyPair, PublicKey, SecretKeyBox};
use serde_json::{Value, json};

const PUBLIC_KEY: &str = include_str!("../../../assets/updater.pub");
pub const REPO: &str = "xuyungit/VoiceX";

fn decode(value: &str) -> Result<String> {
    Ok(String::from_utf8(STANDARD.decode(value.trim())?)?)
}

fn credential(var: &str, file: &str) -> Result<String> {
    if let Ok(s) = env::var(var)
        && !s.is_empty()
    {
        return Ok(s);
    }
    let home = env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .with_context(|| format!("set {var}"))?;
    Ok(
        fs::read_to_string(Path::new(&home).join(".tauri").join(file))?
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
    )
}

fn official_key() -> Result<KeyPair> {
    let encoded = credential("TAURI_SIGNING_PRIVATE_KEY", "voicex-updater.key")?;
    let password = credential(
        "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
        "voicex-updater.password",
    )?;
    let sk = SecretKeyBox::from_string(&decode(&encoded)?)?.into_secret_key(Some(password))?;
    let pk = PublicKey::from_secret_key(&sk)?;
    ensure!(
        pk == PublicKey::from_box(minisign::PublicKeyBox::from_string(&decode(PUBLIC_KEY)?)?)?,
        "wrong updater signing key"
    );
    Ok(KeyPair { pk, sk })
}

fn url(v: &Version, file: &str, official: bool) -> String {
    if official {
        format!("https://github.com/{REPO}/releases/download/v{v}/{file}")
    } else {
        format!("https://example.invalid/{file}")
    }
}

pub fn sign(
    dir: &Path,
    v: &Version,
    official: bool,
    notes: &str,
    targets: &[Platform],
) -> Result<()> {
    let key = if official {
        official_key()?
    } else {
        let key = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519)?;
        fs::write(
            dir.join("test.pub"),
            STANDARD.encode(key.pk.to_box()?.to_bytes()),
        )?;
        key
    };
    let now = chrono::Utc::now();
    let mut manifest =
        json!({"version":v.to_string(),"notes":notes,"pub_date":now.to_rfc3339(),"platforms":{}});
    for &target in targets {
        let name = target.filename(v);
        let comment = format!("timestamp:{}\tfile:{name}\tversion:{v}", now.timestamp());
        let sig = minisign::sign(
            Some(&key.pk),
            &key.sk,
            fs::File::open(dir.join(&name))?,
            Some(&comment),
            None,
        )?;
        let encoded = STANDARD.encode(sig.to_bytes());
        fs::write(dir.join(format!("{name}.sig")), &encoded)?;
        let entry = json!({"signature":encoded,"url":url(v,&name,official)});
        for platform in target.keys() {
            manifest["platforms"][platform] = entry.clone();
        }
    }
    fs::write(
        dir.join("latest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    let saved: Value = serde_json::from_slice(&fs::read(dir.join("latest.json"))?)?;
    for &target in targets {
        verify_artifact(dir, &saved, v, official, target)?;
    }
    Ok(())
}

pub fn verify_directory(dir: &Path, v: &Version, official: bool) -> Result<()> {
    let manifest: Value = serde_json::from_slice(&fs::read(dir.join("latest.json"))?)?;
    verify_artifact(dir, &manifest, v, official, Platform::HOST)?;
    let intel = Platform::MacIntel;
    if Platform::HOST == Platform::MacArm
        && (dir.join(intel.filename(v)).exists()
            || intel
                .keys()
                .iter()
                .any(|key| manifest["platforms"].get(key).is_some()))
    {
        verify_artifact(dir, &manifest, v, official, intel)?;
    }
    Ok(())
}

pub(super) fn verify_artifact(
    dir: &Path,
    manifest: &Value,
    v: &Version,
    official: bool,
    target: Platform,
) -> Result<()> {
    let key = if official {
        PUBLIC_KEY.to_owned()
    } else {
        fs::read_to_string(dir.join("test.pub"))?
    };
    let pk = minisign_verify::PublicKey::decode(&decode(&key)?)?;
    ensure!(
        manifest["version"] == v.to_string(),
        "wrong manifest version"
    );
    let file = target.filename(v);
    let encoded = fs::read_to_string(dir.join(format!("{file}.sig")))?;
    for platform in target.keys() {
        let entry = &manifest["platforms"][platform];
        ensure!(
            entry["url"] == url(v, &file, official) && entry["signature"] == encoded,
            "invalid manifest entry for {platform}"
        );
    }
    let sig = minisign_verify::Signature::decode(&decode(&encoded)?)?;
    pk.verify(&fs::read(dir.join(&file))?, &sig, true)?;
    ensure!(
        sig.trusted_comment()
            .ends_with(&format!("\tfile:{file}\tversion:{v}")),
        "wrong artifact or version"
    );
    println!("Verified {file}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_mac_archives_use_distinct_signed_entries_and_one_key() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let v = Version::new(1, 2, 3);
        let targets = [Platform::MacArm, Platform::MacIntel];
        for p in targets {
            fs::write(dir.join(p.filename(&v)), p.arch())?;
        }
        sign(dir, &v, false, "notes", &targets)?;
        let mut m: Value = serde_json::from_slice(&fs::read(dir.join("latest.json"))?)?;
        assert_eq!(m["platforms"].as_object().unwrap().len(), 4);
        assert_eq!(
            m["platforms"]["darwin-x86_64"]["url"],
            "https://example.invalid/VoiceX_1.2.3_x86_64.app.tar.gz"
        );
        m["platforms"]["darwin-x86_64"] = m["platforms"]["darwin-aarch64"].clone();
        assert!(verify_artifact(dir, &m, &v, false, Platform::MacIntel).is_err());
        verify_artifact(dir, &m, &v, false, Platform::MacArm)
    }

    #[test]
    fn updater_rejects_changed_payload_or_alias() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let v = Version::new(1, 2, 3);
        let file = dir.join(Platform::HOST.filename(&v));
        fs::write(&file, b"fixture")?;
        sign(dir, &v, false, "test", &[Platform::HOST])?;
        assert!(verify_directory(dir, &v, true).is_err());
        fs::write(&file, b"tampered")?;
        assert!(verify_directory(dir, &v, false).is_err());
        fs::write(&file, b"fixture")?;
        let path = dir.join("latest.json");
        let mut manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
        let [primary, alias] = Platform::HOST.keys();
        let mut wrong_url = manifest.clone();
        wrong_url["platforms"][primary]["url"] = json!("https://example.invalid/other");
        assert!(verify_artifact(dir, &wrong_url, &v, false, Platform::HOST).is_err());
        manifest["platforms"][alias] = Value::Null;
        fs::write(path, serde_json::to_vec(&manifest)?)?;
        assert!(verify_directory(dir, &v, false).is_err());
        Ok(())
    }
}
