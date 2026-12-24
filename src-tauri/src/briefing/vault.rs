//! One-way export. Never open a user's note to decide whether to overwrite it.
use super::{Book, BriefItem, Mark, Project};
use crate::prelude::*;
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::{Metadata, OpenOptions};
use std::io::Write;

pub(super) const OFFLINE: &str = "Vault 不可用、不可写或含目录链接。已暂停导出。";
pub(super) const CONFLICT: &str = "有同名笔记，已保留原文。请检查文件冲突。";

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
    fn open(&self, key: &str, item: &BriefItem, create: bool) -> io::Result<Dir> {
        let local = self.validate() && self.root.canonicalize()? == self.root && super::model::hex(key, 16);
        reject_if!(!local, io::ErrorKind::PermissionDenied.into());
        let (dir, date) = (project::open(&self.root)?, item.archive_day.to_string());
        let mut parts = self.folder.split('/').chain([key, date.as_str()]);
        parts.try_fold(dir, |d, name| if create { project::subdir(&d, name) } else { d.open_dir_nofollow(name) })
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

// Local evidence for exactly one in-flight publication. The nonce never
// selects an arbitrary path. Only an enabled item can supply the final name.
records! { derive(PartialEq, Eq)
    #[serde(deny_unknown_fields)]
    pub(super) struct Intent { token: String, item: Mark, proof: String }
}

fn identity(info: &Metadata) -> io::Result<(u64, u64)> {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        reject_if!(info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0, io::ErrorKind::InvalidData.into());
    }
    reject_if!(info.ino() == 0, io::ErrorKind::InvalidData.into());
    Ok((info.dev(), info.ino()))
}

impl Intent {
    pub(super) fn valid(&self) -> bool {
        super::hex(&self.token, 32)
            && super::hex(&self.proof, 64)
            && (1..u32::MAX).contains(&self.item.revision)
            && self.item.brief_id.strip_prefix("brief-").is_some_and(|s| super::hex(s, 24))
    }

    fn pending(&self, item: &BriefItem, previous: Option<u32>) -> bool {
        self.item.brief_id == item.brief_id && previous.unwrap_or(0) < self.item.revision && self.item.revision <= item.revision
    }

    fn recover(&self, owner: &Project, book: &Book, target: &Target, item: &BriefItem) -> io::Result<Option<Staged>> {
        reject_if!(!self.valid(), io::ErrorKind::InvalidData.into());
        let directory = target.open(&book.key, item, false)?;
        let temporary = format!(".kvba-{}.tmp", self.token);
        let info = match directory.symlink_metadata(&temporary) {
            Ok(info) if info.is_file() => info,
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => return Ok(None),
        };
        let staged = Staged { directory, temporary, name: filename(item, self.item.revision), file: identity(&info)?, cleanup: false };
        // A copied book, a different grant or a substituted temporary file
        // must never authorize a receipt or removal of the temporary name.
        Ok((staged.proof(owner, book, item, &self.item)? == self.proof).then_some(staged))
    }
}

impl Project {
    pub(super) fn recover_vault(&self, book: Arc<Book>) -> super::Result<Arc<Book>> {
        let (Some(binding), Some(attempt)) = (&book.vault, &book.vault_attempt) else { return Ok(book) };
        let _lock = self.writer.lock();
        reject_if!(self.view().is_none_or(|b| b.file_hash != book.file_hash), super::CANCELLED);
        self.check_disk(book.file_hash)?;
        let target = binding.target.id();
        let mut next = (*book).clone();
        next.vault_attempt = None;
        let mut recovered = None;
        if let Some((item, _)) = book.unwritten(&target).find(|(item, previous)| attempt.pending(item, *previous))
            && let Some(staged) = attempt.recover(self, &book, &binding.target, item).map_err(|_| OFFLINE)?
        {
            if staged.linked().map_err(|_| OFFLINE)? {
                next.exported.entry(target).or_default().insert(item.brief_id.clone(), attempt.item.revision);
            }
            recovered = Some(staged);
        }
        self.save(next)?;
        // A pre-link interruption can discard its own stage and regenerate
        // from current evidence. Never publish old bytes from the Vault.
        if let Some(mut staged) = recovered {
            staged.cleanup = true;
        }
        self.view().ok_or(super::CANCELLED)
    }
}

records! {resource pub(super) struct Staged {
    directory: Dir, temporary: String, name: String, file: (u64, u64), pub(super) cleanup: bool
} }

impl Staged {
    pub fn write(target: &Target, key: &str, item: &BriefItem, text: &str) -> io::Result<Self> {
        let name = filename(item, item.revision);
        let plain = name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'));
        reject_if!(!plain || Path::new(&name).components().count() != 1, io::ErrorKind::InvalidInput.into());
        let (directory, temporary) = (target.open(key, item, true)?, format!(".kvba-{}.tmp", super::nonce()));
        let mut file = directory.open_with(&temporary, OpenOptions::new().write(true).create_new(true))?;
        let staged = Self { directory, temporary, name, file: identity(&file.metadata()?)?, cleanup: true };
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(staged)
    }

    fn proof(&self, owner: &Project, book: &Book, item: &BriefItem, mark: &Mark) -> io::Result<String> {
        let source = identity(&project::open(&owner.directory)?.dir_metadata()?)?;
        let destination = identity(&self.directory.dir_metadata()?)?;
        let info = self.directory.symlink_metadata(&self.temporary)?;
        reject_if!(!info.is_file() || identity(&info)? != self.file, io::ErrorKind::InvalidData.into());
        let birth = info.created().ok().map(|t| t.into_std());
        // Rebuild may already have advanced the item. Bind its *published*
        // revision and stable archive fields so a new revision can link back.
        let edition = (mark, item.archive_day, item.published_at, item.learning);
        let context = (source, destination, &book.key, &book.vault, &book.preferences, edition, &self.temporary, self.file, birth);
        Ok(blake3::hash(&serde_json::to_vec(&context).map_err(io::Error::other)?).to_hex().to_string())
    }

    pub(super) fn intent(&self, owner: &Project, book: &Book, item: &BriefItem) -> io::Result<Intent> {
        let token = self.temporary.strip_prefix(".kvba-").and_then(|s| s.strip_suffix(".tmp")).ok_or(io::ErrorKind::InvalidData)?.to_owned();
        let mark = item.mark();
        let proof = self.proof(owner, book, item, &mark)?;
        Ok(Intent { token, item: mark, proof })
    }

    pub(super) fn in_destination(&self, target: &Target, key: &str, item: &BriefItem) -> io::Result<bool> {
        let current = target.open(key, item, false)?;
        Ok(identity(&current.dir_metadata()?)? == identity(&self.directory.dir_metadata()?)?)
    }

    fn matches(&self, name: &str, links: u64) -> io::Result<bool> {
        match self.directory.symlink_metadata(name) {
            Ok(meta) => Ok(meta.is_file() && meta.nlink() == links && identity(&meta)? == self.file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub(super) fn linked(&self) -> io::Result<bool> {
        Ok(self.matches(&self.temporary, 2)? && self.matches(&self.name, 2)?)
    }

    /// Creating a link is atomic and never replaces a destination, including
    /// a note created between the staging and commit steps. Fail closed on
    /// filesystems without hard links.
    pub fn commit(&self) -> io::Result<()> {
        reject_if!(!self.matches(&self.temporary, 1)?, io::ErrorKind::InvalidData.into());
        self.directory.hard_link(&self.temporary, &self.directory, &self.name)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.cleanup && (self.matches(&self.temporary, 1).unwrap_or(false) || self.linked().unwrap_or(false)) {
            let _ = self.directory.remove_file(&self.temporary);
        }
    }
}
