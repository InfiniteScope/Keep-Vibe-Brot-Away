//! Feed keys never cross the publication boundary. A second, machine-bound
//! key wraps each random feed key for local restarts, independently of LLM keys.
use crate::crypto::{Wrapped, random};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::{Deserialize, Serialize};

use super::{Channel, Result};

const KEY_ERROR: &str = "无法在本机读取简报密钥。请检查原电脑上的配置，或关闭后重新配对。";
const ENCRYPT_ERROR: &str = "无法加密简报，已取消发布。";
pub(super) const MAX_ENVELOPE: usize = 512 * 1024;

const LOCAL: &[u8] = b"kvba.pages.local.v1";

records! { sealed struct Envelope { v: u8, seq: u64, nonce: String, data: String } }

pub(super) fn wrap(project: &str, repo: &str, id: &str) -> Result<Wrapped> {
    Wrapped::seal(LOCAL, &format!("{project}|{repo}|{id}"), &random::<32>()?)
}

impl Channel {
    fn open_key(&self, project: &str) -> Result<[u8; 32]> {
        self.wrapped.open(LOCAL, &format!("{project}|{}|{}", self.repo, self.id)).and_then(|k| k.try_into().ok()).ok_or(KEY_ERROR)
    }

    pub(super) fn pairing_text(&self, project: &str) -> Result<String> {
        Ok(format!("KVBA1:{}:{}:{}", self.repo, self.id, B64.encode(self.open_key(project)?)))
    }

    queries! { aad(&self, seq: u64) -> String = format!("kvba.pages.v1|{}|{}|{seq}", self.repo, self.id); }

    pub(super) fn encrypt(&self, project: &str, seq: u64, xml: &[u8]) -> Result<Vec<u8>> {
        let (nonce, cipher) = (random::<12>()?, Aes256Gcm::new((&self.open_key(project)?).into()));
        let data = cipher.encrypt(Nonce::from_slice(&nonce), Payload { msg: xml, aad: self.aad(seq).as_bytes() }).map_err(|_| ENCRYPT_ERROR)?;
        let bytes = serde_json::to_vec(&Envelope { v: 1, seq, nonce: B64.encode(nonce), data: B64.encode(data) }).map_err(|_| ENCRYPT_ERROR)?;
        reject_if!(bytes.len() > MAX_ENVELOPE, "简报超出加密文件上限，已取消发布。");
        Ok(bytes)
    }

    /// Used only to reconcile a lost GitHub response. An unverified remote
    /// version can never advance the local receipt or authorize an overwrite.
    pub(super) fn verify(&self, project: &str, bytes: &[u8]) -> Option<(u64, Vec<u8>)> {
        return_if!(bytes.len() > MAX_ENVELOPE, None);
        let env: Envelope = serde_json::from_slice(bytes).ok()?;
        return_if!(env.v != 1 || env.seq == 0, None);
        let nonce: [u8; 12] = B64.decode(env.nonce).ok()?.try_into().ok()?;
        let xml = Aes256Gcm::new((&self.open_key(project).ok()?).into())
            .decrypt(Nonce::from_slice(&nonce), Payload { msg: &B64.decode(env.data).ok()?, aad: self.aad(env.seq).as_bytes() })
            .ok()?;
        Some((env.seq, xml))
    }
}
