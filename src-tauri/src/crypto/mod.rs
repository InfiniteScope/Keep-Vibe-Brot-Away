//! 加密存储:AES-256-GCM,密钥由 HKDF(机器指纹,随机 salt) 派生。禁止 MD5。
//!
//! secrets.enc 结构(JSON):{ salt, nonce, data } 其中 data = AES-GCM(keys_json)

use crate::prelude::*;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use rand::RngCore;

const SECRETS: &[u8] = b"kvba-v2-secrets";

pub const PROVIDERS: &[&str] = &["openai", "google", "anthropic"];

// In quoted ioreg keys the first pair of adjacent quotes straddles '='.
// Keep the old extraction only for authenticating previously saved envelopes.
#[cfg(any(test, target_os = "macos"))]
fn platform_uuid(text: &str) -> Option<(String, Option<String>)> {
    let tail = text.split_once("IOPlatformUUID")?.1.lines().next()?;
    let current = tail.split_once('=')?.1.split('"').nth(1)?.trim();
    (!current.is_empty()).then(|| (current.into(), tail.split('"').nth(1).filter(|v| *v != current).map(str::to_owned)))
}

fn binding() -> (String, Option<String>) {
    #[cfg(windows)]
    let id = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Cryptography")
        .and_then(|k| k.get_value("MachineGuid"))
        .unwrap_or_else(|_| format!("{}-{:?}", std::env::var("COMPUTERNAME").unwrap_or_default(), std::env::consts::ARCH));
    #[cfg(target_os = "macos")]
    let id = {
        if let Ok(out) = std::process::Command::new("ioreg").args(["-rd1", "-c", "IOPlatformExpertDevice"]).output()
            && let Some(ids) = platform_uuid(&String::from_utf8_lossy(&out.stdout))
        {
            return ids;
        }
        std::fs::read_to_string("/etc/hostname").unwrap_or_else(|_| "mac-unknown".into())
    };
    #[cfg(target_os = "linux")]
    let id = std::fs::read_to_string("/etc/machine-id")
        .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
        .unwrap_or_else(|_| "linux-unknown".into())
        .trim()
        .to_owned();
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let id = "unknown".into();
    (id, None)
}

queries! { pub machine_id() -> String = binding().0; }

fn expand(id: &str, salt: &[u8], usage: &[u8]) -> [u8; 32] {
    let mut key = [0; 32];
    hkdf::Hkdf::<sha2::Sha256>::new(Some(salt), id.as_bytes()).expand(usage, &mut key).expect("HKDF 32 bytes");
    key
}

queries! { pub derive_key(machine_id: &str, salt: &[u8]) -> [u8; 32] = expand(machine_id, salt, SECRETS); }

pub(crate) fn random<const N: usize>() -> Result<[u8; N], &'static str> {
    let mut bytes = [0; N];
    rand::rngs::OsRng.try_fill_bytes(&mut bytes).map_err(|_| "无法生成安全凭证。")?;
    Ok(bytes)
}

records! { sealed derive(Clone, PartialEq, Eq) pub(crate) struct Wrapped { salt: [u8; 16], nonce: [u8; 12], pub ciphertext: Vec<u8> } }

impl Wrapped {
    pub(crate) fn seal(usage: &[u8], aad: &str, msg: &[u8]) -> Result<Self, &'static str> {
        let (salt, nonce) = (random::<16>()?, random::<12>()?);
        let cipher = Aes256Gcm::new(&expand(&machine_id(), &salt, usage).into());
        let ciphertext = cipher.encrypt((&nonce).into(), Payload { msg, aad: aad.as_bytes() }).map_err(|_| "本机加密失败。")?;
        Ok(Self { salt, nonce, ciphertext })
    }

    pub(crate) fn open(&self, usage: &[u8], aad: &str) -> Option<Vec<u8>> {
        let (id, legacy) = binding();
        std::iter::once(id).chain(legacy).find_map(|machine| {
            let cipher = Aes256Gcm::new(&expand(&machine, &self.salt, usage).into());
            cipher.decrypt((&self.nonce).into(), Payload { msg: &self.ciphertext, aad: aad.as_bytes() }).ok()
        })
    }
}

records! { stored
    #[derive(Default, Clone)] pub struct KeysFile { #[serde(default)] pub keys: HashMap<String, String> }
    pub struct SecretEnvelope { pub salt: String, pub nonce: String, pub data: String }
}

/// 密钥环:负责加密读写 dataDir/secrets.enc
pub struct Keyring {
    path: PathBuf,
}

impl Keyring {
    queries! { pub new(data_dir: &Path) -> Self = Self { path: data_dir.join("secrets.enc") }; }

    /// 加密并写盘(生成新 salt/nonce)
    pub fn save(&self, keys: &KeysFile) -> anyhow::Result<()> {
        let Wrapped { salt, nonce, ciphertext } = Wrapped::seal(SECRETS, "", &serde_json::to_vec(keys)?).map_err(anyhow::Error::msg)?;
        let env = SecretEnvelope { salt: hex::encode(salt), nonce: hex::encode(nonce), data: hex::encode(ciphertext) };
        crate::state::write_json(&self.path, &env)
    }

    fn decrypt(&self) -> Option<KeysFile> {
        let env: SecretEnvelope = crate::state::read_json(&self.path)?;
        let (salt, nonce) = (hex::decode(env.salt).ok()?.try_into().ok()?, hex::decode(env.nonce).ok()?.try_into().ok()?);
        serde_json::from_slice(&Wrapped { salt, nonce, ciphertext: hex::decode(env.data).ok()? }.open(SECRETS, "")?).ok()
    }

    queries! {
        pub load(&self) -> KeysFile = self.decrypt().unwrap_or_default();
        pub get(&self, provider: &str) -> Option<String> = self.load().keys.get(provider).filter(|v| !v.is_empty()).cloned();
    }

    /// 写入 / 清空(key 为空即删除条目)某个 provider 的密钥
    pub fn set(&self, provider: &str, key: &str) -> anyhow::Result<()> {
        let mut keys = if self.path.try_exists()? {
            self.decrypt().ok_or_else(|| anyhow::anyhow!("无法读取原密钥文件，已保留原文件。"))?
        } else {
            KeysFile::default()
        };
        if key.is_empty() {
            keys.keys.remove(provider);
        } else {
            keys.keys.insert(provider.to_string(), key.to_string());
        }
        self.save(&keys)
    }

    /// 返回"已配 key 的 provider" 列表(不泄漏密钥本体)
    pub fn present_providers(&self) -> Vec<String> {
        self.load().keys.iter().filter(|(_, v)| !v.is_empty()).map(|(k, _)| k.clone()).collect()
    }
}

/// 设置面板保存密钥(留空 = 清除该 provider 的密钥)
#[tauri::command]
pub fn secrets_put(state: App<'_>, provider: String, key: String) -> Result<(), String> {
    reject_if!(!PROVIDERS.contains(&provider.as_str()), format!("不支持的 provider:{provider}"));
    Keyring::new(&state.data_dir).set(&provider, key.trim()).map_err(|e| format!("写入失败:{e}"))
}

// 测试是否已配置 provider(用于设置面板显示,不返回密钥)
state_command!(secrets_test -> Vec<String>, |s| Keyring::new(&s.data_dir).present_providers());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioreg_identity_uses_the_value_not_the_space_between_quotes() {
        let sample = r#""IOPlatformUUID" = "0000-ABCD""#;
        assert_eq!(platform_uuid(sample), Some(("0000-ABCD".into(), Some(" = ".into()))));
        assert_eq!(platform_uuid(r#"IOPlatformUUID = "0000-ABCD""#), Some(("0000-ABCD".into(), None)));
        assert_eq!(platform_uuid("IOPlatformUUID\nunrelated = \"id\""), None);
    }

    #[test]
    fn previous_formats_remain_readable_and_cannot_cross_purposes() {
        let dir = tempfile::tempdir().unwrap();
        let ring = Keyring::new(dir.path());
        let mut key = [0; 32];
        let salt = [5; 16];
        let nonce = [7; 12];
        hkdf::Hkdf::<sha2::Sha256>::new(Some(&salt), machine_id().as_bytes()).expand(b"kvba-v2-secrets", &mut key).unwrap();
        let json = br#"{"keys":{"openai":"fixture"}}"#;
        let data = Aes256Gcm::new(&key.into()).encrypt((&nonce).into(), json.as_slice()).unwrap();
        let env = SecretEnvelope { salt: hex::encode(salt), nonce: hex::encode(nonce), data: hex::encode(&data) };
        crate::state::write_json(&ring.path, &env).unwrap();
        assert_eq!(ring.get("openai").unwrap(), "fixture");
        let envelope = Wrapped { salt, nonce, ciphertext: data };
        assert!(envelope.open(b"kvba.pages.local.v1", "").is_none());
        assert!(envelope.open(SECRETS, "unrelated").is_none());
        ring.set("google", "test").unwrap();
        assert_eq!(ring.get("openai").unwrap(), "fixture");
    }
    #[test]
    fn old_envelope_roundtrips_and_damaged_keys_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let ring = Keyring::new(dir.path());
        ring.set("openai", "sample-a").unwrap();
        ring.set("google", "sample-b").unwrap();
        ring.set("openai", "").unwrap();
        assert_eq!(ring.present_providers(), vec!["google"]);
        assert_eq!(ring.get("google").as_deref(), Some("sample-b"));
        let mut file: SecretEnvelope = crate::state::read_json(&ring.path).unwrap();
        for nonce in ["00", "a中"] {
            file.nonce = nonce.into();
            let previous = serde_json::to_vec(&file).unwrap();
            std::fs::write(&ring.path, &previous).unwrap();
            assert!(ring.get("google").is_none());
            assert!(ring.set("google", "fake").is_err());
            assert_eq!(std::fs::read(&ring.path).unwrap(), previous);
        }
    }
}
