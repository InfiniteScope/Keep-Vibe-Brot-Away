//! One writer per project covers evidence collection, user decisions and
//! acknowledgements. The application-wide core lock never spans Git or IO.
use super::*;
use capability::Inventory;
use store::CognitionSnapshot;
use workunit::git;

pub(crate) type Writer = Arc<tokio::sync::Mutex<()>>;

pub(crate) async fn writer(state: &AppState, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
    let lock = state.core.lock().projects.entry(key.to_owned()).or_default().writer.clone();
    lock.lock_owned().await
}

async fn continuous(path: &str, previous: &Inventory, current: &Inventory) -> bool {
    if previous.branch != current.branch {
        return false;
    }
    match (&previous.head, &current.head) {
        (Some(old), Some(new)) if old != new => {
            if !matches!(old.len(), 40 | 64) || !old.bytes().all(|b| b.is_ascii_hexdigit()) {
                return false;
            }
            git::bounded(path, &["merge-base", "--is-ancestor", old, new], &[], 128, 3).await.is_some()
        }
        (Some(_), None) => false,
        _ => true,
    }
}

impl CognitionSnapshot {
    /// A manual refresh only creates a new version when its evidence changed.
    /// A just-finished turn already reserved one revision for the entire batch.
    pub(crate) async fn update_inventory(&mut self, path: &str, turn: bool) -> bool {
        let t = &mut self.project.timeline;
        let changed = match baseline::scan(path).await {
            Ok(i) => {
                let same = match &t.inventory {
                    Some(previous) => continuous(path, previous, &i).await,
                    None => true,
                };
                t.adopt(i, same)
            }
            Err(_) => {
                let was = t.incomplete;
                t.incomplete = true;
                !was
            }
        };
        if changed && !turn {
            self.project.revision = self.project.revision.saturating_add(1);
        }
        changed
    }
}

pub(crate) fn persist(dir: &Path, snapshot: &CognitionSnapshot, expected: Option<&str>) -> Result<(), store::CognitionStoreError> {
    store::save_under_lease(dir, &snapshot.project_key, snapshot, expected).map(|_| ())
}

pub(crate) async fn write(state: &Arc<AppState>, snapshot: CognitionSnapshot, allow_volatile: bool) -> Result<bool, &'static str> {
    let key = snapshot.project_key.clone();
    let blocked = state.cognition_blocked.contains(&key);
    let expected = state.core.lock().projects.get(&key).and_then(|l| l.persisted_id.clone());
    let (snapshot, saved) = if blocked {
        (snapshot, false)
    } else {
        let (root, lease) = (state.data_dir.clone(), state.lease.clone());
        spawn_blocking(move || {
            // Cancellation of the caller must not release the profile while
            // this blocking write is still running.
            let target = lease.verify_root().and_then(|_| crate::state::lease::project_directory(&root, &snapshot.project_key));
            let Ok(target) = target else {
                log::error!("无法安全打开项目目录，跳过快照写入。");
                return (snapshot, false);
            };
            let result = persist(&target, &snapshot, expected.as_deref());
            drop(lease);
            let saved = match result {
                Ok(()) => true,
                Err(e @ store::CognitionStoreError::Durability { .. }) => {
                    log::error!("快照已更新，断电后是否保留尚未确认。{e}");
                    true
                }
                Err(e) => {
                    log::error!("认知快照未写入。{e}");
                    false
                }
            };
            (snapshot, saved)
        })
        .await
        .map_err(|_| "保存项目记录的任务已中断。")?
    };
    if !saved && !allow_volatile {
        return Err("项目记录未能保存。请核对存储目录权限和快照完整性后再试。");
    }
    {
        let mut core = state.core.lock();
        let live = core.projects.get_mut(&key).ok_or("项目已切换。")?;
        if saved {
            live.persisted_id = Some(snapshot.snapshot_id.clone());
        }
        live.unsaved = !saved;
        // Only replace the three persisted fields. Keep the incoming event
        // queue, pending turn boundaries, displayed versions and writer lock.
        live.restore_snapshot(snapshot);
    }
    Ok(saved)
}
