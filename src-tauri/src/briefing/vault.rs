//! One-way export. Never open a user's note to decide whether to overwrite it.
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cap_fs_ext::DirExt;
use cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};

use super::model::BriefItem;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Target {
    pub root: PathBuf,
    pub folder: String,
}

fn component(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 64
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        && name.trim() == name
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "com1"
                | "com2"
                | "com3"
                | "com4"
                | "com5"
                | "com6"
                | "com7"
                | "com8"
                | "com9"
                | "lpt1"
                | "lpt2"
                | "lpt3"
                | "lpt4"
                | "lpt5"
                | "lpt6"
                | "lpt7"
                | "lpt8"
                | "lpt9"
        )
}

impl Target {
    pub fn validate(&self) -> bool {
        #[cfg(windows)]
        {
            use std::path::{Component, Prefix};
            if !matches!(self.root.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            {
                return false;
            }
        }
        self.root.is_absolute()
            && self.root.parent().is_some()
            && self.folder.len() <= 240
            && self.folder.split('/').all(component)
    }

    pub fn authorize(mut self) -> Result<Self, &'static str> {
        if !self.validate() {
            return Err(
                "请选择本机 Vault 的绝对路径，子目录只用文字、数字、空格、短横线、下划线或 /。",
            );
        }
        let root = self
            .root
            .canonicalize()
            .map_err(|_| "Vault 暂时无法访问，请检查路径。")?;
        if !root.is_dir() || root.parent().is_none() {
            return Err("请选择已有的 Vault 目录。");
        }
        self.root = root;
        if !self.validate() {
            return Err("请选择本机目录。");
        }
        Ok(self)
    }

    pub fn id(&self) -> String {
        blake3::hash(&serde_json::to_vec(self).unwrap())
            .to_hex()
            .to_string()
    }

    pub fn directory(&self, key: &str, item: &BriefItem) -> PathBuf {
        self.root
            .join(&self.folder)
            .join(key)
            .join(item.archive_day.to_string())
    }

    // Reopen the authorized directory, never create a missing Vault. Traverse
    // one validated component at a time relative to a directory capability.
    fn open(&self, key: &str, item: &BriefItem) -> io::Result<Dir> {
        if !self.validate() || self.root.canonicalize()? != self.root || !super::model::hex(key, 16)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut dir = Dir::open_ambient_dir(&self.root, cap_std::ambient_authority())?;
        let date = item.archive_day.to_string();
        for segment in self.folder.split('/').chain([key, date.as_str()]) {
            if let Err(e) = dir.create_dir(segment) {
                if e.kind() != io::ErrorKind::AlreadyExists {
                    return Err(e);
                }
            }
            dir = dir.open_dir_nofollow(segment)?;
        }
        Ok(dir)
    }
}

pub(super) fn filename(item: &BriefItem, revision: u32) -> String {
    if revision == 1 {
        format!("{}.md", item.brief_id)
    } else {
        format!("{}-r{revision}.md", item.brief_id)
    }
}

pub(super) fn markdown(alias: &str, item: &BriefItem, previous: Option<u32>) -> String {
    let r = item.reading();
    let version = previous
        .map(|n| format!("\n[查看前版]({})\n", filename(item, n)))
        .unwrap_or_default();
    let correction = item
        .correction_of
        .as_ref()
        .map(|id| format!("\n更正原条目 {id}。\n"))
        .unwrap_or_default();
    format!(
        "---\nkvba_id: {}\nproject: \"{}\"\nrevision: {}\nverification: {}\npublished_at: {}\nupdated_at: {}\n---\n# {}\n{version}{correction}\n## 观察与依据\n- {}\n- 检查结果{}。{}\n- 本地来源：{}\n\n## 可能的影响\n{}\n\n## 建议\n- [ ] {}\n\n## 我的判断\n",
        item.brief_id, alias, item.revision, item.verification.code(),
        item.published_at.to_rfc3339(), item.updated_at.to_rfc3339(), r.title,
        r.summary, item.verification.label(), r.evidence_summary, item.source_refs.join(" / "), r.impact, r.next_action
    )
}

pub(super) struct Staged {
    directory: Dir,
    temporary: String,
    name: String,
}

impl Staged {
    pub fn write(target: &Target, key: &str, item: &BriefItem, text: &str) -> io::Result<Self> {
        let name = filename(item, item.revision);
        if Path::new(&name).components().count() != 1
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.')
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let directory = target.open(key, item)?;
        let temporary = format!(".kvba-{}.tmp", uuid::Uuid::new_v4().simple());
        let mut file =
            directory.open_with(&temporary, OpenOptions::new().write(true).create_new(true))?;
        let staged = Self {
            directory,
            temporary,
            name,
        };
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(staged)
    }

    /// Creating a link is atomic and never replaces a destination, including
    /// a note created between the staging and commit steps. Fail closed on
    /// filesystems without hard links.
    pub fn commit(&self) -> io::Result<()> {
        self.directory
            .hard_link(&self.temporary, &self.directory, &self.name)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = self.directory.remove_file(&self.temporary);
    }
}
