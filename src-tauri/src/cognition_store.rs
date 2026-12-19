//! Crash-safe persistence for the WorkUnit/Insight cognition ledger.
//!
//! The two collections are stored in one snapshot so a process crash can
//! never expose a new WorkUnit list with an old Insight list (or vice versa).

use crate::prelude::*;
use std::io::Write;

pub const COGNITION_FILE: &str = "cognition.json";
pub const COGNITION_SCHEMA_VERSION: u32 = 2;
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
    pub into_snapshot(self, project_key: impl Into<String>) -> CognitionSnapshot =
        CognitionSnapshot::new(project_key, self.work_units, self.insights);
}

type StoreResult<T> = Result<T, CognitionStoreError>;

#[derive(Debug, thiserror::Error)]
pub enum CognitionStoreError {
    #[error("{operation} cognition file {path} failed: {source}")]
    Io { operation: &'static str, path: PathBuf, source: io::Error },
    #[error("{operation} cognition JSON {path} failed: {source}")]
    Json { operation: &'static str, path: PathBuf, source: serde_json::Error },
    #[error("unsupported cognition schema {found} in {path} (supported: {supported})")]
    UnsupportedSchema { path: PathBuf, found: u32, supported: u32 },
    #[error("cognition project key mismatch in {path} (expected {expected}, found {found})")]
    ProjectKeyMismatch { path: PathBuf, expected: String, found: String },
    #[error("invalid project state in {path}")]
    InvalidState { path: PathBuf },
    /// 原子替换已经完成，但父目录同步失败。文件内容已是新快照，只是
    /// 断电后的目录项耐久性没有得到确认。
    #[error("cognition snapshot {path} was replaced, but parent directory sync failed: {source}")]
    Durability { path: PathBuf, source: io::Error },
}

queries! { in CognitionStoreError;
    io(operation: &'static str, path: &Path, source: io::Error) -> Self = Self::Io { operation, path: path.to_path_buf(), source };
    json(operation: &'static str, path: &Path, source: serde_json::Error) -> Self =
        Self::Json { operation, path: path.to_path_buf(), source };
}

/// Missing files are normal on first run. Invalid JSON and permission errors must
/// remain distinguishable so that a damaged ledger cannot be silently replaced.
pub(crate) fn read_optional<T: serde::de::DeserializeOwned>(path: &Path) -> StoreResult<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| CognitionStoreError::json("decode", path, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CognitionStoreError::io("read", path, e)),
    }
}

pub fn load(dir: &Path, key: &str) -> StoreResult<Option<CognitionSnapshot>> {
    read_snapshot(dir, key, false)
}

/// Only startup may migrate. Read-only projections never race the project writer.
pub(crate) fn restore(dir: &Path, key: &str) -> StoreResult<Option<CognitionSnapshot>> {
    read_snapshot(dir, key, true)
}

fn read_snapshot(dir: &Path, key: &str, migrate: bool) -> StoreResult<Option<CognitionSnapshot>> {
    let path = dir.join(COGNITION_FILE);
    let Some(mut snapshot): Option<CognitionSnapshot> = read_optional(&path)? else { return Ok(None) };
    let upgrade = snapshot.schema_version == 1;
    if upgrade {
        snapshot.project = ProjectState::from_window(key, &snapshot.work_units);
        snapshot.project.migrated = true;
        snapshot.schema_version = COGNITION_SCHEMA_VERSION;
    }
    validate_snapshot(&path, key, &snapshot)?;
    if upgrade && migrate {
        let original = fs::read(&path).map_err(|e| CognitionStoreError::io("backup", &path, e))?;
        let backup = dir.join(format!("cognition.v1-{}.json", short_id(&original, 16)));
        if !backup.try_exists().map_err(|e| CognitionStoreError::io("check backup", &backup, e))? {
            write_atomic(&backup, &original)?;
        }
        let copy = fs::read(&backup).map_err(|e| CognitionStoreError::io("verify backup", &backup, e))?;
        reject_if!(copy != original, CognitionStoreError::InvalidState { path: backup });
        save(dir, key, &snapshot)?;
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

/// Persist one complete snapshot using a same-directory atomic replacement.
pub fn save(project_dir: &Path, expected_project_key: &str, snapshot: &CognitionSnapshot) -> StoreResult<PathBuf> {
    fs::create_dir_all(project_dir).map_err(|error| CognitionStoreError::io("create directory for", project_dir, error))?;
    let target = project_dir.join(COGNITION_FILE);
    validate_snapshot(&target, expected_project_key, snapshot)?;

    // Serialize fully before touching the filesystem. A serialization failure
    // therefore cannot truncate or otherwise affect the last good snapshot.
    let mut payload = serde_json::to_vec_pretty(snapshot).map_err(|e| CognitionStoreError::json("encode", &target, e))?;
    payload.push(b'\n');

    write_atomic(&target, &payload)?;
    Ok(target)
}

fn validate_snapshot(path: &Path, key: &str, s: &CognitionSnapshot) -> StoreResult<()> {
    use CognitionStoreError::*;
    let supported = COGNITION_SCHEMA_VERSION;
    reject_if!(s.schema_version != supported, UnsupportedSchema { path: path.into(), found: s.schema_version, supported });
    reject_if!(s.project_key != key, ProjectKeyMismatch { path: path.into(), expected: key.into(), found: s.project_key.clone() });
    reject_if!(!s.project.valid(key), InvalidState { path: path.into() });
    Ok(())
}

pub(crate) fn write_atomic(target: &Path, payload: &[u8]) -> StoreResult<()> {
    let temp = target.with_file_name(format!(".kvba.{}.tmp", uuid::Uuid::new_v4().simple()));
    write_and_replace_using(&temp, target, payload, replace_file).inspect_err(|err| {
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

    replace(temp, target).map_err(|e| CognitionStoreError::io("replace", target, e))?;
    // Windows uses MOVEFILE_WRITE_THROUGH. Unix also persists the parent entry.
    #[cfg(unix)]
    sync_parent_directory(target).map_err(|source| CognitionStoreError::Durability { path: target.to_owned(), source })?;
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    fs::rename(temp, target)
}

#[cfg(windows)]
fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect_vec();

    let (from, to) = (wide(temp), wide(target));
    let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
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
        CognitionSnapshot::new(project_key, vec![work_unit(&work_unit_id)], vec![insight(&format!("ins_{suffix}"), &work_unit_id)])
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
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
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
