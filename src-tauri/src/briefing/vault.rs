//! One-way export. Never open a user's note to decide whether to overwrite it.
use super::BriefItem;
use crate::prelude::*;
use cap_std::fs::OpenOptions;
use std::io::Write;

records! { #[derive(Debug, PartialEq, Eq)] #[serde(deny_unknown_fields)] pub(super) struct Target { pub root: PathBuf, pub folder: String } }

fn component(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let numbered = lower.strip_prefix("com").or_else(|| lower.strip_prefix("lpt"));
    let device = matches!(lower.as_str(), "con" | "prn" | "aux" | "nul") || matches!(numbered.map(str::as_bytes), Some([b'1'..=b'9']));
    !device && super::public_name(name, 64, "-_ ")
}

impl Target {
    pub fn validate(&self) -> bool {
        #[cfg(windows)]
        {
            use std::path::{Component, Prefix};
            let Some(Component::Prefix(p)) = self.root.components().next() else { return false };
            return_if!(!matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)), false);
        }
        self.root.is_absolute() && self.root.parent().is_some() && self.folder.len() <= 240 && self.folder.split('/').all(component)
    }

    pub fn authorize(mut self) -> Result<Self, &'static str> {
        reject_if!(!self.validate(), "请选择本机 Vault 的绝对路径，子目录只用文字、数字、空格、短横线、下划线或 /。");
        let root = self.root.canonicalize().map_err(|_| "Vault 暂时无法访问，请检查路径。")?;
        reject_if!(!root.is_dir() || root.parent().is_none(), "请选择已有的 Vault 目录。");
        self.root = root;
        reject_if!(!self.validate(), "请选择本机目录。");
        Ok(self)
    }

    queries! {
        pub id(&self) -> String = blake3::hash(&serde_json::to_vec(self).unwrap()).to_hex().to_string();
        pub directory(&self, key: &str, item: &BriefItem) -> PathBuf =
            self.root.join(&self.folder).join(key).join(item.archive_day.to_string());
    }

    // Reopen the authorized directory, never create a missing Vault. Traverse
    // one validated component at a time relative to a directory capability.
    fn open(&self, key: &str, item: &BriefItem) -> io::Result<Dir> {
        let local = self.validate() && self.root.canonicalize()? == self.root && super::model::hex(key, 16);
        reject_if!(!local, io::ErrorKind::PermissionDenied.into());
        let (dir, date) = (project::open(&self.root)?, item.archive_day.to_string());
        let mut parts = self.folder.split('/').chain([key, date.as_str()]);
        parts.try_fold(dir, |d, name| project::subdir(&d, name))
    }
}

queries! { pub(super) filename(item: &BriefItem, revision: u32) -> String =
if revision == 1 { format!("{}.md", item.brief_id) } else { format!("{}-r{revision}.md", item.brief_id) }; }

pub(super) fn markdown(alias: &str, item: &BriefItem, previous: Option<u32>) -> String {
    let super::model::Reading { title, summary, impact, next_action, evidence_summary } = item.reading();
    let (code, label) = item.verification.labels();
    let sources = item.source_refs.join(" / ");
    let version = previous.map(|n| format!("\n[查看前版]({})\n", filename(item, n))).unwrap_or_default();
    let correction = item.correction_of.as_ref().map(|id| format!("\n更正原条目 {id}。\n")).unwrap_or_default();
    format!(
        "---\nkvba_id: {}\nproject: \"{alias}\"\nrevision: {}\nverification: {code}\npublished_at: {}\nupdated_at: {}\n---\n\
         # {title}\n{version}{correction}\n## 观察与依据\n- {summary}\n- 检查结果{label}。{evidence_summary}\n- 本地来源：{sources}\n\
         \n## 可能的影响\n{impact}\n\n## 建议\n- [ ] {next_action}\n\n## 我的判断\n",
        item.brief_id,
        item.revision,
        item.published_at.to_rfc3339(),
        item.updated_at.to_rfc3339()
    )
}

records! {resource pub(super) struct Staged { directory: Dir, temporary: String, name: String } }

impl Staged {
    pub fn write(target: &Target, key: &str, item: &BriefItem, text: &str) -> io::Result<Self> {
        let name = filename(item, item.revision);
        let plain = name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'));
        reject_if!(!plain || Path::new(&name).components().count() != 1, io::ErrorKind::InvalidInput.into());
        let (directory, temporary) = (target.open(key, item)?, format!(".kvba-{}.tmp", super::nonce()));
        let mut file = directory.open_with(&temporary, OpenOptions::new().write(true).create_new(true))?;
        let staged = Self { directory, temporary, name };
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(staged)
    }

    /// Creating a link is atomic and never replaces a destination, including
    /// a note created between the staging and commit steps. Fail closed on
    /// filesystems without hard links.
    pub fn commit(&self) -> io::Result<()> {
        self.directory.hard_link(&self.temporary, &self.directory, &self.name)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = self.directory.remove_file(&self.temporary);
    }
}
