//! Crash-safe persistence for the WorkUnit/Insight cognition ledger.
//!
//! Work units, insights and the project timeline are one atomic snapshot.
//! v3 keeps v2 binaries from silently discarding decisions and acknowledgements.

use crate::prelude::*;
use crate::state::lease::Writer;
use std::io::Write;

mod interrupted;
pub(crate) use interrupted::cleanup_interrupted_writes;

pub const COGNITION_FILE: &str = "cognition.json";
pub const COGNITION_SCHEMA_VERSION: u32 = 3;
pub const LEGACY_WORK_UNITS_FILE: &str = "work-units.json";
pub const LEGACY_INSIGHTS_FILE: &str = "insights.json";

records! { projection #[derive(Debug, PartialEq)] pub struct CognitionSnapshot
    from pub CognitionSnapshot::new(project_key: impl Into<String>, work_units: Vec<WorkUnit>, insights: Vec<Insight>) {
        let project_key=project_key.into();
        let project=ProjectState::from_window(&project_key, &work_units);
    } {
        pub schema_version: u32 = COGNITION_SCHEMA_VERSION, pub snapshot_id: String = uuid::Uuid::new_v4().to_string(),
        pub project_key: String, pub saved_at: i64 = Utc::now().timestamp_millis(),
        pub work_units: Vec<WorkUnit>, pub insights: Vec<Insight>,
        #[serde(default)] pub(crate) project: ProjectState,
    }
}

records! { local #[derive(PartialEq)] pub struct LegacyArtifacts {
    pub work_units: Vec<WorkUnit>, pub insights: Vec<Insight>,
    pub work_units_present: bool, pub insights_present: bool,
} }

queries! { in LegacyArtifacts;
    pub is_complete(&self) -> bool = self.work_units_present && self.insights_present;
    pub(crate) validate(&self, dir: &Path, key: &str) -> StoreResult<()> =
        validate_records(dir, key, &self.work_units, &self.insights);
    pub into_snapshot(self, project_key: impl Into<String>) -> CognitionSnapshot =
        CognitionSnapshot::new(project_key, self.work_units, self.insights);
}

type StoreResult<T> = Result<T, CognitionStoreError>;

// Display is used in application logs. Keep paths, keys and source text
// available to code inspecting the error, but out of its log message.
#[derive(Debug, thiserror::Error)]
pub enum CognitionStoreError {
    #[error("{operation} cognition file failed ({:?})", .source.kind())]
    Io { operation: &'static str, path: PathBuf, source: io::Error },
    #[error("{operation} cognition JSON failed ({:?}, line {}, column {})", .source.classify(), .source.line(), .source.column())]
    Json { operation: &'static str, path: PathBuf, source: serde_json::Error },
    #[error("unsupported cognition schema {found} (supported {supported})")]
    UnsupportedSchema { path: PathBuf, found: u32, supported: u32 },
    #[error("cognition project key mismatch")]
    ProjectKeyMismatch { path: PathBuf, expected: String, found: String },
    #[error("invalid project state")]
    InvalidState { path: PathBuf },
    /// 原子替换已经完成，但父目录同步失败。文件内容已是新快照，只是
    /// 断电后的目录项耐久性没有得到确认。
    #[error("cognition snapshot was replaced, but parent directory sync failed ({:?})", .source.kind())]
    Durability { path: PathBuf, source: io::Error },
}

queries! { in CognitionStoreError;
    io(operation: &'static str, path: &Path, source: io::Error) -> Self = Self::Io { operation, path: path.to_path_buf(), source };
    json(operation: &'static str, path: &Path, source: serde_json::Error) -> Self =
        Self::Json { operation, path: path.to_path_buf(), source };
}

/// Missing files are normal on first run. Invalid JSON and permission errors must
/// remain distinguishable so that a damaged ledger cannot be silently replaced.
fn read_optional<T: serde::de::DeserializeOwned>(path: &Path) -> StoreResult<Option<T>> {
    read_bytes(path)?.map(|bytes| serde_json::from_slice(&bytes).map_err(|e| CognitionStoreError::json("decode", path, e))).transpose()
}

pub(crate) fn read_bytes(path: &Path) -> StoreResult<Option<Vec<u8>>> {
    // Only an absent directory entry is a first launch. Reading through a
    // dangling link also reports NotFound, and a linked migration backup
    // could point back to the very snapshot about to be replaced.
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => {
            use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
            use std::io::Read;
            let read = |e| CognitionStoreError::io("read", path, e);
            let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
            let name = path.file_name().ok_or_else(|| CognitionStoreError::InvalidState { path: path.into() })?;
            let options = &mut cap_std::fs::OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            let mut file = project::open(dir).and_then(|dir| dir.open_with(name, options)).map_err(read)?;
            let entry = file.metadata().map_err(read)?;
            reject_if!(!entry.is_file() || entry.nlink() != 1, CognitionStoreError::InvalidState { path: path.into() });
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(read)?;
            Ok(Some(bytes))
        }
        Ok(_) => Err(CognitionStoreError::InvalidState { path: path.into() }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CognitionStoreError::io("inspect", path, e)),
    }
}

pub fn load(dir: &Path, key: &str) -> StoreResult<Option<CognitionSnapshot>> {
    read_snapshot(dir, key, None)
}

/// Only startup may migrate. Read-only projections never race the project writer.
pub(crate) fn restore(dir: &Path, key: &str) -> StoreResult<Option<CognitionSnapshot>> {
    return_if!(missing_directory(dir), Ok(None));
    let writer = project_writer(dir)?;
    if let Err(error) = cleanup_interrupted_writes(dir) {
        log::warn!("认知临时文件未能清理，保留原件并继续校验快照。{:?}", error.kind());
    }
    read_snapshot(dir, key, Some(&writer))
}

fn missing_directory(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn project_writer(dir: &Path) -> StoreResult<Writer> {
    fs::create_dir_all(dir).map_err(|e| CognitionStoreError::io("create directory for", dir, e))?;
    crate::state::lease::exclusive(dir).map_err(|e| CognitionStoreError::io("lock writer for", dir, e))
}

fn verify_writer(dir: &Path, writer: &Writer) -> StoreResult<()> {
    writer.verify_root().map_err(|e| CognitionStoreError::io("verify writer for", dir, e))
}

// Resolve aliases before choosing a profile, then write to that same path.
// Never create a missing component just to resolve a following "..": doing
// that after selecting a lock could change an independent path into a profile.
fn write_directory(dir: &Path) -> io::Result<PathBuf> {
    use crate::state::lease;
    let absolute = std::path::absolute(dir)?;
    if let Some(parent) = absolute.parent()
        && parent.file_name().is_some_and(|s| s.eq_ignore_ascii_case("projects"))
        && !missing_directory(parent)
    {
        lease::check_directory(parent)?;
    }
    let mut existing = absolute.as_path();
    while missing_directory(existing) {
        reject_if!(existing.file_name().is_none(), io::ErrorKind::InvalidInput.into());
        existing = existing.parent().ok_or(io::ErrorKind::InvalidInput)?;
    }
    if existing == absolute {
        lease::check_directory(existing)?;
    }
    let mut target = existing.canonicalize()?;
    if existing != absolute {
        target.push(absolute.strip_prefix(existing).expect("ancestor of the requested directory"));
    }
    Ok(target)
}

// The public store also supports independent ledgers. A ledger in the
// application's projects/<key> layout belongs to its profile: take that
// lock first, even on a first save where the project doesn't yet exist.
fn profile_writer(dir: &Path, key: &str) -> StoreResult<(PathBuf, Option<Writer>)> {
    let error = |e| CognitionStoreError::io("lock profile for", dir, e);
    let path = write_directory(dir).map_err(error)?;
    let root = path.parent().filter(|p| p.file_name().is_some_and(|s| s.eq_ignore_ascii_case("projects"))).and_then(Path::parent);
    let name = path.file_name().and_then(|s| s.to_str()).filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let (Some(root), Some(name)) = (root, name) else { return Ok((path, None)) };
    reject_if!(key != name, CognitionStoreError::ProjectKeyMismatch { path: dir.into(), expected: name.into(), found: key.into() });
    fs::create_dir_all(root).map_err(error)?;
    let writer = crate::state::lease::exclusive(root).map_err(error)?;
    Ok((path, Some(writer)))
}

// Check the schema before applying any serde defaults. Some fields may be
// explicitly null, but silently losing them would discard a reader position
// or a compaction boundary. IgnoredAny checks their presence without building
// another copy of the (potentially large) work units or project state.
records! { input
    struct Header {
        #[serde(rename="schemaVersion")] version:u32,
        project: Option<ProjectFields>,
    }
    struct ProjectFields {
        #[serde(rename="cursor")] _cursor:serde::de::IgnoredAny,
        #[serde(rename="coveredSince")] _since:serde::de::IgnoredAny,
        timeline:Option<TimelineFields>,
    }
    struct TimelineFields {
        #[serde(rename="inventory")] _inventory:serde::de::IgnoredAny,
        #[serde(rename="acknowledged")] _ack:serde::de::IgnoredAny,
        #[serde(rename="acknowledgedAt")] _at:serde::de::IgnoredAny,
        #[serde(rename="expiredAccepts")] expired_accepts:Option<serde::de::IgnoredAny>,
    }
}

fn decode(path: &Path, key: &str, bytes: &[u8]) -> StoreResult<(u32, CognitionSnapshot)> {
    let error = |e| CognitionStoreError::json("decode", path, e);
    let Header { version, project } = serde_json::from_slice(bytes).map_err(error)?;
    let supported = COGNITION_SCHEMA_VERSION;
    reject_if!(!(1..=supported).contains(&version), CognitionStoreError::UnsupportedSchema { path: path.into(), found: version, supported });
    let timeline = project.as_ref().and_then(|p| p.timeline.as_ref());
    reject_if!(
        (version == 1) != project.is_none() || (version == supported && timeline.is_none_or(|t| t.expired_accepts.is_none())),
        CognitionStoreError::InvalidState { path: path.into() }
    );
    let mut snapshot: CognitionSnapshot = serde_json::from_slice(bytes).map_err(error)?;
    if version == 1 {
        snapshot.project = ProjectState::from_window(key, &snapshot.work_units);
        snapshot.project.migrated = true;
    } else if version == 2 && timeline.is_none() {
        // v2 already knows about the compacted prefix. Rebuild only the
        // window's timeline and keep its cursor, checks and revision intact.
        let window = ProjectState::from_window(key, &snapshot.work_units);
        let offset = snapshot.project.revision.saturating_sub(window.revision);
        snapshot.project.timeline = window.timeline;
        for version in snapshot.project.timeline.unit_versions.values_mut() {
            *version += offset;
        }
    }
    snapshot.schema_version = supported;
    validate_snapshot(path, key, &snapshot)?;
    Ok((version, snapshot))
}

/// Preserve the exact input, including whitespace and fields this version
/// cannot interpret. A conflicting backup is never permission to replace it.
pub(crate) fn backup_checked(backup: &Path, original: &[u8]) -> StoreResult<()> {
    let mut copy = read_bytes(backup)?;
    if copy.is_none() {
        // A concurrent creator may have installed a different backup since
        // the read. Publish without replacement, then verify the winner.
        match write_atomic_using(backup, original, publish_new_file) {
            Err(CognitionStoreError::Io { operation: "replace", source, .. }) if source.kind() == io::ErrorKind::AlreadyExists => {}
            result => result?,
        }
        copy = read_bytes(backup)?;
    }
    reject_if!(copy.as_deref() != Some(original), CognitionStoreError::InvalidState { path: backup.into() });
    Ok(())
}

// Standalone writers do not own every staging file in the directory.
#[cfg(any(unix, test))]
pub(crate) fn finish_backup_link(backup: &Path, original: &[u8], writer: &Writer) -> StoreResult<()> {
    interrupted::finish_link(backup, writer, |bytes| bytes == original).map_err(|e| CognitionStoreError::io("finish publication of", backup, e))
}

fn read_snapshot(dir: &Path, key: &str, migrate: Option<&Writer>) -> StoreResult<Option<CognitionSnapshot>> {
    let path = dir.join(COGNITION_FILE);
    let Some(original) = read_bytes(&path)? else { return Ok(None) };
    let (version, snapshot) = decode(&path, key, &original)?;
    if let Some(writer) = migrate
        && version != COGNITION_SCHEMA_VERSION
    {
        verify_writer(dir, writer)?;
        let backup = dir.join(format!("cognition.v{version}-{}.json", short_id(&original, 16)));
        backup_checked(&backup, &original)?;
        // A different process could have written a newer snapshot while
        // the backup was being created. Never replace that revision.
        reject_if!(read_bytes(&path)?.as_deref() != Some(original.as_slice()), CognitionStoreError::InvalidState { path });
        publish_snapshot(dir, key, &snapshot, writer, replace_file)?;
    }
    Ok(Some(snapshot))
}

/// Read the legacy two-file representation without modifying or deleting it.
///
/// This helper is intended only for migration when `cognition.json` is absent.
/// It recovers one valid side when the other file does not exist and exposes
/// presence flags so the caller can report an incomplete migration.
pub fn load_legacy(project_dir: &Path) -> StoreResult<Option<LegacyArtifacts>> {
    let work_units = read_optional(&project_dir.join(LEGACY_WORK_UNITS_FILE))?;
    let insights = read_optional(&project_dir.join(LEGACY_INSIGHTS_FILE))?;
    let (work_units_present, insights_present) = (work_units.is_some(), insights.is_some());
    return_if!(!work_units_present && !insights_present, Ok(None));
    let (work_units, insights) = (work_units.unwrap_or_default(), insights.unwrap_or_default());
    Ok(Some(LegacyArtifacts { work_units, insights, work_units_present, insights_present }))
}

/// Normal writes never perform a schema migration or overwrite a broken file.
fn current_snapshot(dir: &Path, key: &str, writer: &Writer) -> StoreResult<Option<CognitionSnapshot>> {
    verify_writer(dir, writer)?;
    let path = dir.join(COGNITION_FILE);
    #[cfg(unix)]
    interrupted::finish_link(&path, writer, |bytes| decode(&path, key, bytes).is_ok_and(|(version, _)| version == COGNITION_SCHEMA_VERSION))
        .map_err(|e| CognitionStoreError::io("finish publication of", &path, e))?;
    let Some(bytes) = read_bytes(&path)? else { return Ok(None) };
    let (version, snapshot) = decode(&path, key, &bytes)?;
    reject_if!(version != COGNITION_SCHEMA_VERSION, CognitionStoreError::InvalidState { path });
    Ok(Some(snapshot))
}

/// Replace a complete snapshot unconditionally, after validating the previous
/// file under the project lease. Read-modify-write callers use [`save_if_current`].
pub fn save(project_dir: &Path, expected_project_key: &str, snapshot: &CognitionSnapshot) -> StoreResult<PathBuf> {
    let (target, _profile) = profile_writer(project_dir, expected_project_key)?;
    let writer = project_writer(&target)?;
    let current = current_snapshot(&target, expected_project_key, &writer)?;
    commit(&target, expected_project_key, snapshot, current, &writer)?;
    Ok(project_dir.join(COGNITION_FILE))
}

/// Hold the project lease from the persisted ID check through publication.
/// Pass `None` for a first write. Changed data must have a fresh snapshot ID.
pub fn save_if_current(dir: &Path, key: &str, snapshot: &CognitionSnapshot, expected: Option<&str>) -> StoreResult<PathBuf> {
    reject_if!(expected.is_some() && missing_directory(dir), CognitionStoreError::InvalidState { path: dir.join(COGNITION_FILE) });
    let (target, _profile) = profile_writer(dir, key)?;
    save_under_lease(&target, key, snapshot, expected)?;
    Ok(dir.join(COGNITION_FILE))
}

/// Startup recovery and runtime writers already hold the profile lock.
pub(crate) fn save_under_lease(dir: &Path, key: &str, snapshot: &CognitionSnapshot, expected: Option<&str>) -> StoreResult<PathBuf> {
    let stale = || CognitionStoreError::InvalidState { path: dir.join(COGNITION_FILE) };
    reject_if!(expected.is_some() && missing_directory(dir), stale());
    let writer = project_writer(dir)?;
    let current = current_snapshot(dir, key, &writer)?;
    reject_if!(current.as_ref().map(|s| s.snapshot_id.as_str()) != expected, stale());
    commit(dir, key, snapshot, current, &writer)
}

fn commit(dir: &Path, key: &str, snapshot: &CognitionSnapshot, current: Option<CognitionSnapshot>, writer: &Writer) -> StoreResult<PathBuf> {
    if current.as_ref().is_some_and(|s| s.snapshot_id == snapshot.snapshot_id) {
        reject_if!(current.as_ref() != Some(snapshot), CognitionStoreError::InvalidState { path: dir.join(COGNITION_FILE) });
        verify_writer(dir, writer)?;
        return Ok(dir.join(COGNITION_FILE));
    }
    let first = current.is_none();
    drop(current);
    // Even a creator outside the lease protocol must not lose its file
    // between our first-write check and publication (including legacy import).
    let publish = if first { publish_new_file } else { replace_file };
    publish_snapshot(dir, key, snapshot, writer, publish)
}

fn publish_snapshot(
    project_dir: &Path, expected_project_key: &str, snapshot: &CognitionSnapshot, writer: &Writer, publish: fn(&Path, &Path) -> io::Result<()>,
) -> StoreResult<PathBuf> {
    let target = project_dir.join(COGNITION_FILE);
    validate_snapshot(&target, expected_project_key, snapshot)?;

    // Serialize fully before touching the filesystem. A serialization failure
    // therefore cannot truncate or otherwise affect the last good snapshot.
    let mut payload = serde_json::to_vec_pretty(snapshot).map_err(|e| CognitionStoreError::json("encode", &target, e))?;
    payload.push(b'\n');

    verify_writer(project_dir, writer)?;
    write_atomic_using(&target, &payload, |temp, dest| {
        writer.verify_root()?;
        publish(temp, dest)
    })?;
    Ok(target)
}

fn validate_snapshot(path: &Path, key: &str, s: &CognitionSnapshot) -> StoreResult<()> {
    use CognitionStoreError::*;
    let supported = COGNITION_SCHEMA_VERSION;
    reject_if!(s.schema_version != supported, UnsupportedSchema { path: path.into(), found: s.schema_version, supported });
    reject_if!(s.project_key != key, ProjectKeyMismatch { path: path.into(), expected: key.into(), found: s.project_key.clone() });
    reject_if!(s.snapshot_id.trim().is_empty() || !s.project.valid(key), InvalidState { path: path.into() });
    // Before any compaction, every indexed turn must still be in the
    // snapshot. A segment reset can leave older turns unindexed. Once a
    // cursor exists a late turn can have been observed again after retirement.
    let indexed = &s.project.timeline.unit_versions;
    if s.project.cursor.is_none() && !indexed.is_empty() {
        let ids = s.work_units.iter().map(|u| &u.id).collect::<HashSet<_>>();
        reject_if!(indexed.keys().any(|id| !ids.contains(id)), InvalidState { path: path.into() });
    }
    validate_records(path, key, &s.work_units, &s.insights)
}

// A matching envelope cannot establish ownership of individual work units.
// Check legacy pairs before import, too. A numeric JSON value can overflow an
// f32 to infinity and then serialize as null, breaking the next startup.
fn validate_records(path: &Path, key: &str, units: &[WorkUnit], insights: &[Insight]) -> StoreResult<()> {
    // The live recorder already accepts each ID only once. Replaying
    // conflicting records would associate a single citation with both.
    if units.iter().any(|u| u.project_id.strip_prefix("proj_") != Some(key))
        || insights.iter().any(|i| !i.confidence.is_finite())
        || !units.iter().map(|u| &u.id).all_unique()
        || !insights.iter().map(|i| &i.id).all_unique()
    {
        return Err(CognitionStoreError::InvalidState { path: path.into() });
    }
    Ok(())
}

pub(crate) fn write_atomic(target: &Path, payload: &[u8]) -> StoreResult<()> {
    write_atomic_using(target, payload, replace_file)
}

fn write_atomic_using(target: &Path, payload: &[u8], publish: impl FnOnce(&Path, &Path) -> io::Result<()>) -> StoreResult<()> {
    let temp = target.with_file_name(interrupted::temporary_name(uuid::Uuid::new_v4()));
    write_and_replace_using(&temp, target, payload, publish).inspect_err(|err| {
        when!(matches!(err, CognitionStoreError::Io { operation, .. } if *operation != "create temporary") => _ = fs::remove_file(temp));
    })
}

fn write_and_replace_using(temp: &Path, target: &Path, data: &[u8], replace: impl FnOnce(&Path, &Path) -> io::Result<()>) -> StoreResult<()> {
    let error = |op| move |e| CognitionStoreError::io(op, temp, e);
    let mut file = fs::File::create_new(temp).map_err(error("create temporary"))?;
    file.write_all(data).map_err(error("write temporary"))?;
    file.flush().map_err(error("flush temporary"))?;
    file.sync_all().map_err(error("sync temporary"))?;
    drop(file);

    #[cfg(test)]
    crate::state::process_tests::checkpoint(target, "synced");
    replace(temp, target).map_err(|e| CognitionStoreError::io("replace", target, e))?;
    #[cfg(test)]
    crate::state::process_tests::checkpoint(target, "replaced");
    // Windows uses MOVEFILE_WRITE_THROUGH. Unix also persists the parent entry.
    #[cfg(unix)]
    sync_parent_directory(target).map_err(|source| CognitionStoreError::Durability { path: target.to_owned(), source })?;
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    fs::rename(temp, target)
}

#[cfg(not(windows))]
fn publish_new_file(temp: &Path, target: &Path) -> io::Result<()> {
    fs::hard_link(temp, target)?;
    #[cfg(all(test, unix))]
    crate::state::process_tests::checkpoint(target, "linked");
    // The backup is committed. A leftover second name is safe to reap on
    // restart and must not prevent syncing the directory entry.
    let _ = fs::remove_file(temp);
    Ok(())
}

#[cfg(windows)]
fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    move_file(temp, target, true)
}

#[cfg(windows)]
fn publish_new_file(temp: &Path, target: &Path) -> io::Result<()> {
    move_file(temp, target, false)
}

#[cfg(windows)]
fn move_file(temp: &Path, target: &Path, replace: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect_vec();

    let (from, to) = (wide(temp), wide(target));
    let flags = MOVEFILE_WRITE_THROUGH | if replace { MOVEFILE_REPLACE_EXISTING } else { 0 };
    // Windows readers can hold a short-lived sharing lock. Retain all four attempts.
    for delay in [10, 20, 40, 0] {
        return_if!(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } != 0, Ok(()));
        let e = io::Error::last_os_error();
        let retry = matches!(e.raw_os_error().map(|c| c as u32), Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED));
        reject_if!(delay == 0 || !retry, e);
        std::thread::sleep(Duration::from_millis(delay));
    }
    unreachable!()
}

#[cfg(unix)]
fn sync_parent_directory(target: &Path) -> io::Result<()> {
    let parent = target.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "target has no parent"))?;
    fs::File::open(parent)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insight::{Evidence, EvidenceKind, InsightType, RiskLevel};
    use crate::workunit::{ChangeSet, WorkUnitMode};

    mod contention;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("kvba-cognition-store-test-{}", uuid::Uuid::new_v4().simple()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn data_files(&self) -> usize {
            let lock = fs::symlink_metadata(self.path().join(crate::state::lease::LOCK_NAME)).unwrap();
            assert!(lock.is_file() && lock.len() == 0);
            fs::read_dir(self.path()).unwrap().count() - 1
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn work_unit(id: &str) -> WorkUnit {
        WorkUnit {
            id: id.into(),
            project_id: "proj_test".into(),
            session_id: "session".into(),
            agent: String::new(),
            goal: "test atomic persistence".into(),
            mode: WorkUnitMode::Control,
            start_at: 1,
            active_since: None,
            end_at: 2,
            events: vec!["event-1".into()],
            change_set: ChangeSet::default(),
            tests: Vec::new(),
            executions: Vec::new(),
        }
    }

    fn insight(id: &str, work_unit_id: &str) -> Insight {
        Insight {
            id: id.into(),
            work_unit_id: work_unit_id.into(),
            kind: InsightType::Explain,
            risk_signals: vec![],
            conclusion: "snapshot saved".into(),
            evidence: vec![Evidence { kind: EvidenceKind::Event, reference: "event-1".into(), excerpt: "done".into() }],
            importance: "durability".into(),
            suggested_action: "none".into(),
            risk_level: RiskLevel::Info,
            confidence: 1.0,
        }
    }

    fn snapshot(project_key: &str, suffix: &str) -> CognitionSnapshot {
        let work_unit_id = format!("wu_{suffix}");
        let unit = WorkUnit { project_id: format!("proj_{project_key}"), ..work_unit(&work_unit_id) };
        CognitionSnapshot::new(project_key, vec![unit], vec![insight(&format!("ins_{suffix}"), &work_unit_id)])
    }

    #[test]
    fn duplicate_turns_and_findings_are_not_replayed_as_independent_evidence() {
        let dir = TestDir::new();
        let path = dir.path().join(COGNITION_FILE);
        let good = snapshot("project-a", "0000000000000001");
        for duplicate_turn in [true, false] {
            let mut s = good.clone();
            if duplicate_turn {
                let mut other = s.work_units[0].clone();
                other.session_id = "a different session".into();
                s.work_units.push(other);
            } else {
                let mut other = s.insights[0].clone();
                other.conclusion = "conflicting finding".into();
                s.insights.push(other);
            }
            let mut value = serde_json::to_value(&s).unwrap();
            for version in [3, 2, 1] {
                value["schemaVersion"] = json!(version);
                if version == 1 {
                    value.as_object_mut().unwrap().remove("project");
                }
                let bytes = serde_json::to_vec(&value).unwrap();
                fs::write(&path, &bytes).unwrap();
                assert!(load(dir.path(), "project-a").is_err());
                assert!(restore(dir.path(), "project-a").is_err());
                assert!(save(dir.path(), "project-a", &good).is_err());
                assert_eq!(fs::read(&path).unwrap(), bytes);
                assert_eq!(dir.data_files(), 1);
            }
            let pair = LegacyArtifacts { work_units: s.work_units, insights: s.insights, work_units_present: true, insights_present: true };
            assert!(pair.validate(dir.path(), "project-a").is_err());
        }
    }

    #[test]
    fn nested_foreign_work_units_block_snapshot_replacement_and_migration() {
        let dir = TestDir::new();
        let path = dir.path().join(COGNITION_FILE);
        let mut value = serde_json::to_value(snapshot("project-a", "old")).unwrap();
        value["workUnits"][0]["projectId"] = json!("proj_project-b");
        for version in [3, 2, 1] {
            value["schemaVersion"] = json!(version);
            if version == 1 {
                value.as_object_mut().unwrap().remove("project");
            }
            let bytes = serde_json::to_vec(&value).unwrap();
            fs::write(&path, &bytes).unwrap();
            assert!(load(dir.path(), "project-a").is_err());
            assert!(restore(dir.path(), "project-a").is_err());
            assert!(save(dir.path(), "project-a", &snapshot("project-a", "new")).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(dir.data_files(), 1);
        }
    }

    #[test]
    fn missing_indexed_turns_are_rejected_only_before_compaction() {
        let dir = TestDir::new();
        let path = dir.path().join(COGNITION_FILE);
        let mut s = snapshot("project-a", "0000000000000001");
        assert_eq!(s.project.timeline.unit_versions.len(), 1);
        let good = s.work_units.pop().unwrap();
        for version in [3, 2] {
            s.schema_version = version;
            let bytes = serde_json::to_vec(&s).unwrap();
            fs::write(&path, &bytes).unwrap();
            assert!(restore(dir.path(), "project-a").is_err());
            assert!(save(dir.path(), "project-a", &snapshot("project-a", "new")).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        s.schema_version = COGNITION_SCHEMA_VERSION;
        let mut compacted = s.clone();
        compacted.project.retire(&good);
        compacted.project.timeline.observe(&good, 1);
        assert!(compacted.project.cursor.is_some());
        fs::write(&path, serde_json::to_vec(&compacted).unwrap()).unwrap();
        assert_eq!(load(dir.path(), "project-a").unwrap(), Some(compacted));
        // A branch change may clear the current segment's index while the
        // preceding segment remains available for historical inspection.
        s.work_units.push(good);
        s.project.timeline.unit_versions.clear();
        fs::write(&path, serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(load(dir.path(), "project-a").unwrap(), Some(s));
    }

    #[test]
    fn foreign_legacy_records_stay_out_of_memory_and_never_become_a_snapshot() {
        let root = TestDir::new();
        let key = project_key("project-a");
        let dir = root.path().join("projects").join(&key);
        fs::create_dir_all(&dir).unwrap();
        let foreign = snapshot(&project_key("project-b"), "foreign");
        let bytes = serde_json::to_vec(&foreign.work_units).unwrap();
        fs::write(dir.join(LEGACY_WORK_UNITS_FILE), &bytes).unwrap();
        for complete in [false, true] {
            if complete {
                fs::write(dir.join(LEGACY_INSIGHTS_FILE), "[]").unwrap();
            }
            let (core, blocked) = crate::state::load_persisted(root.path()).unwrap();
            assert!(blocked.contains(&key));
            assert!(!core.projects.contains_key(&key));
            assert_eq!(fs::read(dir.join(LEGACY_WORK_UNITS_FILE)).unwrap(), bytes);
            assert!(!dir.join(COGNITION_FILE).exists());
        }
        let own = snapshot(&key, "own");
        fs::write(dir.join(LEGACY_WORK_UNITS_FILE), serde_json::to_vec(&own.work_units).unwrap()).unwrap();
        let (core, blocked) = crate::state::load_persisted(root.path()).unwrap();
        assert!(blocked.is_empty());
        assert_eq!(core.projects[&key].work_units[0], own.work_units[0]);
        assert_eq!(load(&dir, &key).unwrap().unwrap().work_units, own.work_units);
    }

    #[test]
    fn invalid_confidence_cannot_turn_a_good_snapshot_into_an_unreadable_one() {
        let dir = TestDir::new();
        let good = snapshot("project-a", "original");
        let path = save(dir.path(), "project-a", &good).unwrap();
        let before = fs::read(&path).unwrap();
        for confidence in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bad = snapshot("project-a", "bad");
            bad.insights[0].confidence = confidence;
            assert!(save_if_current(dir.path(), "project-a", &bad, Some(&good.snapshot_id)).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(load(dir.path(), "project-a").unwrap().as_ref(), Some(&good));
        }
    }

    #[test]
    fn store_error_display_redacts_paths_project_keys_and_input() {
        use CognitionStoreError::*;
        let path = || PathBuf::from("dir-canary/cognition.json");
        let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "io-canary");
        let json = decode(&path(), "expected-canary", br#"{"schemaVersion":"json-canary"}"#).unwrap_err();
        let io = CognitionStoreError::io("read", &path(), denied());
        // Callers still have the original typed errors for diagnosis.
        assert!(std::error::Error::source(&json).unwrap().to_string().contains("json-canary"));
        assert!(std::error::Error::source(&io).unwrap().to_string().contains("io-canary"));
        for (err, hint) in [
            (json, "line 1"),
            (io, "PermissionDenied"),
            (UnsupportedSchema { path: path(), found: 99, supported: 3 }, "99"),
            (ProjectKeyMismatch { path: path(), expected: "expected-canary".into(), found: "found-canary".into() }, "mismatch"),
            (InvalidState { path: path() }, "invalid"),
            (Durability { path: path(), source: denied() }, "sync"),
        ] {
            let message = err.to_string();
            assert!(!message.contains("canary"));
            assert!(message.contains(hint));
        }
    }

    #[test]
    fn missing_snapshot_is_not_an_error() {
        let dir = TestDir::new();
        assert_eq!(load(dir.path(), "project-a").unwrap(), None);
    }

    #[test]
    fn saves_and_loads_one_complete_snapshot() {
        let dir = TestDir::new();
        let expected = snapshot("project-a", "first");
        let path = save(dir.path(), "project-a", &expected).unwrap();
        assert_eq!(path, dir.path().join(COGNITION_FILE));
        assert_eq!(load(dir.path(), "project-a").unwrap(), Some(expected));
    }

    fn legacy_json() -> Vec<u8> {
        let mut old = serde_json::to_value(snapshot("project-a", "old")).unwrap();
        old["schemaVersion"] = json!(1);
        old.as_object_mut().unwrap().remove("project");
        serde_json::to_vec_pretty(&old).unwrap()
    }

    #[test]
    fn numeric_overflow_during_legacy_read_cannot_migrate_to_a_null_confidence() {
        let dir = TestDir::new();
        let path = dir.path().join(COGNITION_FILE);
        // Valid JSON f64 numbers may overflow an f32. Serializing infinity
        // produces null, which the next load cannot decode as a confidence.
        let data = String::from_utf8(legacy_json()).unwrap().replace("\"confidence\": 1.0", "\"confidence\": 1e80");
        assert!(data.contains("1e80"));
        fs::write(&path, &data).unwrap();
        assert!(restore(dir.path(), "project-a").is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), data);
        assert_eq!(dir.data_files(), 1);
    }

    fn old_v2() -> Value {
        // v2 stored the execution scope in the key's digest. The display
        // flag, alert metadata and independent reader timeline came later.
        let mut failed = work_unit("wu_0000000000000001");
        failed.project_id = "proj_project-a".into();
        failed.tests.push(workunit::TestResult { name: "npm test".into(), status: TestStatus::Failed, evidence: "event-1".into() });
        failed.executions.push(workunit::ExecutionRecord {
            event_id: "event-1".into(),
            command: "npm test".into(),
            cwd: "C:/repo/web".into(),
            result_source: "adapter".into(),
            exit_code: Some(1),
            ..Default::default()
        });
        let mut latest = work_unit("wu_0000000000000066");
        latest.project_id = failed.project_id.clone();
        latest.end_at = 102;
        let mut s = CognitionSnapshot::new("project-a", vec![latest], vec![]);
        s.project.revision = 102;
        s.project.covered_since = Some(2);
        s.project.retire(&failed);
        let mut old = serde_json::to_value(s).unwrap();
        old["schemaVersion"] = json!(2);
        old["project"].as_object_mut().unwrap().remove("timeline");
        let group = &mut old["project"]["checks"]["groups"][0];
        group.as_object_mut().unwrap().remove("topic");
        group.as_object_mut().unwrap().remove("recurring");
        group["original"][0].as_object_mut().unwrap().remove("scoped");
        group["open"][0]["key"].as_object_mut().unwrap().remove("scoped");
        old
    }

    #[test]
    fn v2_retains_compacted_checks_cursor_and_real_revision() {
        let dir = TestDir::new();
        let path = dir.path().join(COGNITION_FILE);
        let old = old_v2();
        let bytes = serde_json::to_vec_pretty(&old).unwrap();
        let backup = dir.path().join(format!("cognition.v2-{}.json", short_id(&bytes, 16)));
        fs::write(&path, &bytes).unwrap();
        let preview = load(dir.path(), "project-a").unwrap().unwrap();
        assert_eq!(preview.schema_version, 3);
        assert_eq!(preview.snapshot_id, old["snapshotId"]);
        assert_eq!(preview.project.revision, 102);
        assert_eq!(preview.project.covered_since, Some(2));
        assert_eq!(serde_json::to_value(&preview.project.cursor).unwrap(), old["project"]["cursor"]);
        assert_eq!(preview.project.timeline.updated, 102);
        assert_eq!(preview.project.timeline.unit_versions["wu_0000000000000066"], 102);
        assert_eq!(preview.unresolved().groups.len(), 1);
        assert_eq!(preview.unresolved().groups[0].brief_id, old["project"]["checks"]["groups"][0]["briefId"]);
        assert!(!preview.unresolved().groups[0].open[0].key.scoped);
        assert!(!backup.exists());
        assert!(save(dir.path(), "project-a", &preview).is_err());
        assert!(save_if_current(dir.path(), "project-a", &preview, Some(&preview.snapshot_id)).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::write(&backup, b"broken").unwrap();
        assert!(restore(dir.path(), "project-a").is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::write(&backup, &bytes).unwrap();
        assert_eq!(restore(dir.path(), "project-a").unwrap(), Some(preview.clone()));
        assert_eq!(load(dir.path(), "project-a").unwrap(), Some(preview));
        assert_eq!(fs::read(&backup).unwrap(), bytes);
        let upgraded: Value = read_optional(&path).unwrap().unwrap();
        assert_eq!(upgraded["schemaVersion"], 3);
        assert!(upgraded["project"]["timeline"].is_object());
    }

    #[test]
    fn v2_with_existing_timeline_keeps_explicit_decisions_acknowledgement_and_daily_samples() {
        use crate::project_state::timeline::Checkpoint;
        let dir = TestDir::new();
        let mut s = snapshot("project-a", "test");
        let point = Checkpoint { version: 1, at: 16, ..Default::default() };
        s.project.timeline.acknowledged = Some(point.clone());
        s.project.timeline.acknowledged_at = Some(18);
        s.project.timeline.daily.push_back(point);
        s.project.timeline.updated = 16;
        s.project.timeline.decisions.push(
            serde_json::from_value(json!({
                "id":"decision-123456789012345678901234",
                "entry":{"kind":"goal","text":"只在本机保留","reason":"","cost":""},
                "at":15,"version":1,"segment":0
            }))
            .unwrap(),
        );
        let mut old = serde_json::to_value(&s).unwrap();
        old["schemaVersion"] = json!(2);
        let bytes = serde_json::to_vec(&old).unwrap();
        let backup = dir.path().join(format!("cognition.v2-{}.json", short_id(&bytes, 16)));
        fs::write(dir.path().join(COGNITION_FILE), &bytes).unwrap();
        assert_eq!(restore(dir.path(), "project-a").unwrap(), Some(s.clone()));
        assert_eq!(fs::read(&backup).unwrap(), bytes);
        assert_eq!(restore(dir.path(), "project-a").unwrap(), Some(s));
        assert_eq!(dir.data_files(), 2);
    }

    #[test]
    fn incomplete_v3_or_newer_files_cannot_be_restored_or_replaced_by_an_empty_snapshot() {
        let dir = TestDir::new();
        let path = dir.path().join(COGNITION_FILE);
        let s = snapshot("project-a", "original");
        let value = serde_json::to_value(&s).unwrap();
        let mut cases = Vec::new();
        for field in [
            "/project",
            "/snapshotId",
            "/project/timeline",
            "/project/cursor",
            "/project/coveredSince",
            "/project/checks",
            "/project/timeline/decisions",
            "/project/timeline/expiredAccepts",
            "/project/timeline/acknowledged",
            "/project/timeline/acknowledgedAt",
            "/project/timeline/inventory",
        ] {
            let mut bad = value.clone();
            let (parent, key) = field.rsplit_once('/').unwrap();
            bad.pointer_mut(parent).unwrap().as_object_mut().unwrap().remove(key).unwrap();
            cases.push(serde_json::to_vec(&bad).unwrap());
        }
        let mut future = value.clone();
        future["schemaVersion"] = json!(4);
        cases.push(serde_json::to_vec(&future).unwrap());
        let mut mislabelled = value;
        mislabelled["schemaVersion"] = json!(1);
        cases.push(serde_json::to_vec(&mislabelled).unwrap());
        cases.push(b"{broken".to_vec());
        let empty = CognitionSnapshot::new("project-a", vec![], vec![]);
        for bytes in cases {
            fs::write(&path, &bytes).unwrap();
            assert!(load(dir.path(), "project-a").is_err());
            assert!(restore(dir.path(), "project-a").is_err());
            assert!(save(dir.path(), "project-a", &empty).is_err());
            assert!(save_if_current(dir.path(), "project-a", &empty, Some(&s.snapshot_id)).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(dir.data_files(), 1);
        }
    }

    #[test]
    fn preview_is_read_only_and_startup_upgrades_once_with_verified_backup() {
        let dir = TestDir::new();
        let path = dir.path().join(COGNITION_FILE);
        let original = legacy_json();
        let backup = dir.path().join(format!("cognition.v1-{}.json", short_id(&original, 16)));
        fs::write(&path, &original).unwrap();
        let preview = load(dir.path(), "project-a").unwrap().unwrap();
        assert!(preview.project.migrated);
        assert_eq!(preview.project.revision, 1);
        assert!(!backup.exists());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(restore(dir.path(), "project-a").unwrap(), Some(preview.clone()));
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_ne!(fs::read(&path).unwrap(), original);
        assert_eq!(restore(dir.path(), "project-a").unwrap(), Some(preview));
        assert_eq!(dir.data_files(), 2);
    }

    #[test]
    fn an_unavailable_link_is_not_a_missing_snapshot_or_legacy_file() {
        for name in [COGNITION_FILE, LEGACY_WORK_UNITS_FILE, LEGACY_INSIGHTS_FILE] {
            let dir = TestDir::new();
            let path = dir.path().join(name);
            let missing = dir.path().join("unavailable");
            #[cfg(unix)]
            std::os::unix::fs::symlink(&missing, &path).unwrap();
            #[cfg(windows)]
            if std::os::windows::fs::symlink_file(&missing, &path).is_err() {
                // A dangling junction also reports NotFound on a regular read.
                assert!(
                    std::process::Command::new("cmd")
                        .args(["/D", "/C", "mklink", "/J"])
                        .arg(&path)
                        .arg(&missing)
                        .output()
                        .unwrap()
                        .status
                        .success()
                );
            }
            if name == COGNITION_FILE {
                assert!(restore(dir.path(), "project-a").is_err());
                assert!(save_if_current(dir.path(), "project-a", &snapshot("project-a", "new"), None).is_err());
            } else {
                assert!(load_legacy(dir.path()).is_err());
            }
            assert!(!fs::symlink_metadata(path).unwrap().is_file());
            assert!(!missing.exists());
        }
    }

    #[test]
    fn mismatched_backup_and_corrupt_or_foreign_state_block_migration() {
        let dir = TestDir::new();
        let path = dir.path().join(COGNITION_FILE);
        let old = legacy_json();
        fs::write(&path, &old).unwrap();
        let backup = dir.path().join(format!("cognition.v1-{}.json", short_id(&old, 16)));
        fs::write(&backup, b"incomplete").unwrap();
        assert!(matches!(restore(dir.path(), "project-a"), Err(CognitionStoreError::InvalidState { .. })));
        assert_eq!(fs::read(&path).unwrap(), old);
        assert_eq!(fs::read(&backup).unwrap(), b"incomplete");
        let mut value = serde_json::to_value(snapshot("project-a", "first")).unwrap();
        value["project"]["key"] = json!("project-b");
        for _ in 0..2 {
            let bytes = serde_json::to_vec(&value).unwrap();
            fs::write(&path, &bytes).unwrap();
            assert!(matches!(restore(dir.path(), "project-a"), Err(CognitionStoreError::InvalidState { .. })));
            assert_eq!(fs::read(&path).unwrap(), bytes);
            value.as_object_mut().unwrap().remove("project");
        }
    }

    #[test]
    fn overwrites_existing_snapshot_without_mixing_collections() {
        let dir = TestDir::new();
        save(dir.path(), "project-a", &snapshot("project-a", "old")).unwrap();
        let expected = snapshot("project-a", "new");
        save(dir.path(), "project-a", &expected).unwrap();

        let actual = load(dir.path(), "project-a").unwrap().unwrap();
        assert_eq!(actual, expected);
        assert_eq!(actual.work_units[0].id, "wu_new");
        assert_eq!(actual.insights[0].work_unit_id, "wu_new");
    }

    #[test]
    fn replacement_failure_keeps_the_previous_snapshot() {
        let dir = TestDir::new();
        let target = dir.path().join(COGNITION_FILE);
        let temp = dir.path().join(".cognition.injected.tmp");
        fs::write(&target, b"previous snapshot").unwrap();

        let error = write_and_replace_using(&temp, &target, b"new snapshot", |_, _| {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "injected replacement failure"))
        })
        .unwrap_err();

        assert!(matches!(error, CognitionStoreError::Io { .. }));
        assert_eq!(fs::read(&target).unwrap(), b"previous snapshot");
        assert_eq!(fs::read(&temp).unwrap(), b"new snapshot");
    }

    #[test]
    fn malformed_json_is_not_treated_as_missing() {
        let dir = TestDir::new();
        fs::write(dir.path().join(COGNITION_FILE), b"{not-json").unwrap();
        assert!(matches!(load(dir.path(), "project-a"), Err(CognitionStoreError::Json { .. })));
    }

    #[test]
    fn unsupported_schema_is_reported() {
        let dir = TestDir::new();
        let mut future = snapshot("project-a", "future");
        future.schema_version = COGNITION_SCHEMA_VERSION + 1;
        fs::write(dir.path().join(COGNITION_FILE), serde_json::to_vec(&future).unwrap()).unwrap();
        assert!(matches!(load(dir.path(), "project-a"), Err(CognitionStoreError::UnsupportedSchema { .. })));
    }

    #[test]
    fn project_key_mismatch_is_reported() {
        let dir = TestDir::new();
        let wrong = snapshot("project-b", "wrong");
        fs::write(dir.path().join(COGNITION_FILE), serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(matches!(load(dir.path(), "project-a"), Err(CognitionStoreError::ProjectKeyMismatch { .. })));
    }

    #[test]
    fn save_rejects_snapshot_for_a_different_project() {
        let dir = TestDir::new();
        let wrong = snapshot("project-b", "wrong");
        assert!(matches!(save(dir.path(), "project-a", &wrong), Err(CognitionStoreError::ProjectKeyMismatch { .. })));
        assert!(!dir.path().join(COGNITION_FILE).exists());
    }

    #[test]
    fn reads_complete_legacy_pair_without_deleting_it() {
        let dir = TestDir::new();
        let unit = work_unit("wu_legacy");
        let item = insight("ins_legacy", "wu_legacy");
        let work_units_path = dir.path().join(LEGACY_WORK_UNITS_FILE);
        let insights_path = dir.path().join(LEGACY_INSIGHTS_FILE);
        fs::write(&work_units_path, serde_json::to_vec(std::slice::from_ref(&unit)).unwrap()).unwrap();
        fs::write(&insights_path, serde_json::to_vec(std::slice::from_ref(&item)).unwrap()).unwrap();

        let legacy = load_legacy(dir.path()).unwrap().unwrap();
        assert!(legacy.is_complete());
        assert_eq!(legacy.work_units, vec![unit]);
        assert_eq!(legacy.insights, vec![item]);
        assert!(work_units_path.exists());
        assert!(insights_path.exists());
    }

    #[test]
    fn incomplete_legacy_pair_is_explicit() {
        let dir = TestDir::new();
        fs::write(dir.path().join(LEGACY_WORK_UNITS_FILE), serde_json::to_vec(&[work_unit("wu_only")]).unwrap()).unwrap();

        let legacy = load_legacy(dir.path()).unwrap().unwrap();
        assert!(!legacy.is_complete());
        assert!(legacy.work_units_present);
        assert!(!legacy.insights_present);
        assert!(legacy.insights.is_empty());
    }
}
