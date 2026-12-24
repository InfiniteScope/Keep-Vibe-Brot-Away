//! Controlled, destructive tests of *our own* child processes. Each worker
//! inherits an anonymous pipe and runs inside a fresh synthetic profile.
//! A checkpoint blocks on the pipe, so even slow machines hit the named
//! write boundary. No PID lookup, real application instance or user profile.
use super::*;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::Instant;

mod auxiliary;
mod cards;
mod timer;
use cards::incoming;
#[cfg(windows)]
mod desktop;

const ENTRY: &str = "state::process_tests::worker";
const REQUEST: &str = "KVBA_TEST_PROCESS_REQUEST";
const PROFILE: &str = "profile";
const PROJECT: &str = "synthetic-project";
const KEY: &str = "1234567890abcdef";
const READY: &str = "ready";
const PAUSED: &str = "paused";

#[derive(Debug, Clone, Serialize, Deserialize)]
enum Action {
    Count,
    Budget(usize),
    Configure,
    Provider,
    Deferred,
    BatchBlocked,
    Vault,
    TimedWrite,
    Inspect,
    #[cfg(windows)]
    Immediate,
    Snapshot(Option<String>),
    Answer,
    Mute,
    Conflicted,
    Insert,
    #[cfg(windows)]
    Turn(usize),
    #[cfg(windows)]
    Http(bool),
    #[cfg(windows)]
    Handoff(crate::project_state::HandoffStep),
    Restart,
    Log,
    Prompt,
}

#[derive(Debug, Serialize, Deserialize)]
struct Request {
    id: usize,
    action: Action,
    stop: Option<(String, String)>,
}

impl Request {
    fn marker(&self, name: &str) -> PathBuf {
        PathBuf::from(format!("{}-{name}", self.id))
    }

    fn signal(&self, name: &str) {
        fs::write(self.marker(name), []).unwrap();
        let mut byte = [0];
        std::io::stdin().read_exact(&mut byte).expect("parent must release barrier or kill this process");
        assert_eq!(byte, [1]);
    }
}

static WORKER: OnceLock<Request> = OnceLock::new();

// Count completed OS operations in the parent. A panic or Drop cleanup is
// never credited as a successful run or as an intentional interruption.
#[derive(Default, Serialize)]
struct Counts {
    started: usize,
    finished: usize,
    killed: usize,
    candidates: usize,
    winners: usize,
    granted: u64,
    rejected: u64,
    prompts: usize,
    prompt_retries: usize,
    prompt_waiters: usize,
    migrations: usize,
    checkpoints: std::collections::BTreeMap<String, usize>,
    interrupted: BTreeMap<&'static str, usize>,
}

thread_local! {
    static COUNTS: std::cell::RefCell<Counts> = std::cell::RefCell::default();
}

fn report() {
    let counts = COUNTS.take();
    assert_eq!(counts.started, counts.finished + counts.killed);
    assert_eq!(counts.killed, counts.checkpoints.values().sum::<usize>());
    assert_eq!(counts.killed, counts.interrupted.values().sum::<usize>());
    assert!(counts.killed > 0);
    println!("kvba-processes {}", serde_json::to_string(&counts).unwrap());
}

pub(crate) fn checkpoint(target: &Path, point: &str) {
    #[cfg(windows)]
    if WORKER.get().is_some_and(|r| matches!(r.action, Action::Turn(_) | Action::Handoff(_)))
        && !BOUNDARY.load(std::sync::atomic::Ordering::Acquire)
    {
        return;
    }
    if let Some(request) = WORKER.get()
        && let Some((name, phase)) = &request.stop
        && target.file_name().and_then(|f| f.to_str()) == Some(name)
        && point == phase
    {
        request.signal(PAUSED);
    }
}

#[test]
#[ignore = "private worker, launched only by the process tests with a pipe and a temporary current directory"]
fn worker() {
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(cwd.parent().unwrap(), std::env::temp_dir().canonicalize().unwrap());
    assert!(cwd.file_name().unwrap().to_str().unwrap().starts_with("kvba-writers-"));
    let request: Request = serde_json::from_str(&std::env::var(REQUEST).unwrap()).unwrap();
    assert!(fs::read(request.marker("issued")).unwrap().is_empty());
    WORKER.set(request).unwrap();
    let request = WORKER.get().unwrap();
    request.signal(READY);
    let result = run(request);
    fs::write(request.marker("result"), result).unwrap();
}

struct Process {
    child: Child,
    log: PathBuf,
    base: PathBuf,
    id: usize,
    action: Action,
    stop: Option<(String, String)>,
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.child.try_wait().is_ok_and(|s| s.is_none()) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Process {
    fn wait(&mut self, signal: Option<&str>) -> bool {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "worker {status}: {}", fs::read_to_string(&self.log).unwrap());
                return false;
            }
            if let Some(name) = signal
                && self.base.join(format!("{}-{name}", self.id)).is_file()
            {
                return true;
            }
            assert!(start.elapsed() < Duration::from_secs(45), "worker timeout on {signal:?}: {:?}", self.log);
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    fn release(&mut self) {
        self.child.stdin.as_mut().unwrap().write_all(&[1]).unwrap();
    }

    fn finish(mut self) -> String {
        self.wait(None);
        let result = fs::read_to_string(self.base.join(format!("{}-result", self.id))).unwrap();
        COUNTS.with_borrow_mut(|c| c.finished += 1);
        result
    }

    fn stop_child(&mut self) {
        // A worker panic is a failed drill, even if it happens in the
        // interval between signalling readiness and the parent's kill.
        if let Some(status) = self.child.try_wait().unwrap() {
            panic!("worker exited before kill ({status}): {}", fs::read_to_string(&self.log).unwrap());
        }
        self.child.kill().unwrap();
        let status = self.child.wait().unwrap();
        #[cfg(unix)]
        let terminated = std::os::unix::process::ExitStatusExt::signal(&status) == Some(9); // SIGKILL
        #[cfg(windows)]
        let terminated = status.code() == Some(1); // Child::kill uses TerminateProcess, Rust test failures return 101.
        assert!(terminated, "unexpected worker exit ({status}): {}", fs::read_to_string(&self.log).unwrap());
        assert!(!self.base.join(format!("{}-result", self.id)).exists());
        COUNTS.with_borrow_mut(|c| c.killed += 1);
    }

    fn kill_paused(mut self) {
        assert!(
            self.wait(Some(PAUSED)),
            "checkpoint {:?} not reached in {:?}: {}",
            self.stop,
            self.action,
            fs::read_to_string(&self.log).unwrap()
        );
        self.stop_child();
        let (file, phase) = self.stop.as_ref().unwrap();
        let kind = match self.action {
            Action::Answer => "answer",
            Action::Mute => "mute",
            Action::Insert => "insert",
            Action::Budget(_) => "budget",
            Action::Count => "count",
            Action::Log => "decision-log",
            Action::Prompt => "prompt",
            Action::Configure => "settings",
            Action::Provider => "provider",
            Action::Deferred => "deferred",
            Action::Vault => "vault",
            #[cfg(windows)]
            Action::Immediate => "immediate",
            Action::Snapshot(_) => "snapshot",
            Action::Restart => "restart",
            Action::Conflicted | Action::BatchBlocked | Action::TimedWrite | Action::Inspect => unreachable!(),
            #[cfg(windows)]
            Action::Turn(_) => "turn",
            #[cfg(windows)]
            Action::Http(_) => "http",
            #[cfg(windows)]
            Action::Handoff(_) => "handoff",
        };
        COUNTS.with_borrow_mut(|c| {
            *c.checkpoints.entry(format!("{file}/{phase}")).or_default() += 1;
            *c.interrupted.entry(kind).or_default() += 1;
        });
    }
}

struct Lab {
    root: tempfile::TempDir,
    count: usize,
}

impl Lab {
    fn new() -> Self {
        let root = tempfile::Builder::new().prefix("kvba-writers-").tempdir().unwrap();
        fs::create_dir(root.path().join(PROFILE)).unwrap();
        Self { root, count: 0 }
    }

    fn profile(&self) -> PathBuf {
        self.root.path().join(PROFILE)
    }

    fn spawn(&mut self, action: Action, stop: Option<(&str, &str)>) -> Process {
        self.count += 1;
        let request = Request { id: self.count, action, stop: stop.map(|(name, phase)| (name.into(), phase.into())) };
        let base = self.root.path().to_owned();
        fs::File::create_new(base.join(request.marker("issued"))).unwrap();
        let log = base.join(request.marker("log"));
        let output = fs::File::create_new(&log).unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            cmd.env_remove(key).env_remove(key.to_ascii_lowercase());
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let child = cmd
            .args(["--ignored", "--exact", "--nocapture", ENTRY])
            // The proxy matcher distinguishes domain wildcards from IPs.
            // Include numeric loopback even if a system proxy is configured.
            .env("NO_PROXY", "localhost,127.0.0.1,::1")
            .env("no_proxy", "localhost,127.0.0.1,::1")
            .env(REQUEST, serde_json::to_string(&request).unwrap())
            .current_dir(&base)
            .stdin(Stdio::piped())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        COUNTS.with_borrow_mut(|c| c.started += 1);
        Process { child, base, log, id: self.count, action: request.action, stop: request.stop }
    }

    fn start(&mut self, action: Action, stop: Option<(&str, &str)>, count: usize) -> Vec<Process> {
        let mut jobs = (0..count).map(|_| self.spawn(action.clone(), stop)).collect_vec();
        for p in &mut jobs {
            assert!(p.wait(Some(READY)));
        }
        for p in &mut jobs {
            p.release();
        }
        jobs
    }

    fn one(&mut self, action: Action, stop: Option<(&str, &str)>) -> Process {
        self.start(action, stop, 1).pop().unwrap()
    }

    fn interrupt(&mut self, action: Action, file: &str, phase: &str) {
        self.one(action, Some((file, phase))).kill_paused();
    }
}

fn run(req: &Request) -> String {
    let profile = Path::new(PROFILE);
    match &req.action {
        Action::Vault => {
            let note = crate::briefing::test_vault_export(profile, Path::new("vault")).unwrap();
            return note.to_str().unwrap().to_owned();
        }
        #[cfg(windows)]
        Action::Immediate => return desktop::immediate(profile),
        #[cfg(windows)]
        Action::Deferred => return desktop::deliver(profile),
        #[cfg(windows)]
        Action::Http(retry) => return desktop::http(profile, *retry),
        #[cfg(windows)]
        Action::Handoff(step) => {
            let (_app, state) = desktop::open(profile);
            return step.perform(&state, &temporary_checkout(), || BOUNDARY.store(true, std::sync::atomic::Ordering::Release));
        }
        #[cfg(windows)]
        Action::Turn(n) => {
            turn(profile, *n);
            return "ingested".into();
        }
        Action::Snapshot(expected) => {
            let snapshot = store::CognitionSnapshot::new(KEY, vec![], vec![]);
            return match store::save_if_current(&profile.join("projects").join(KEY), KEY, &snapshot, expected.as_deref()) {
                Ok(_) => snapshot.snapshot_id,
                Err(store::CognitionStoreError::InvalidState { .. }) => "stale".into(),
                Err(store::CognitionStoreError::Io { source, .. }) if source.kind() == io::ErrorKind::WouldBlock => "busy".into(),
                Err(e) => panic!("{e:?}"),
            };
        }
        Action::Prompt => {
            project::append_prompt(PROFILE, &prompt(req.id)).unwrap();
            return "appended".into();
        }
        Action::Configure => {
            let settings = Settings { daily_budget: 137, ..Default::default() };
            return auxiliary::standalone(crate::settings::save_settings(profile, &settings));
        }
        Action::Provider => {
            return auxiliary::standalone(crate::crypto::Keyring::new(profile).set("fixture", "new-synthetic-value"));
        }
        Action::Budget(attempts) => {
            let mut grants = 0;
            for _ in 0..*attempts {
                let (dir, _lease) = loop {
                    match lease::acquire(profile) {
                        Ok(profile) => break profile,
                        Err(error) if error.is::<lease::Busy>() => std::thread::sleep(Duration::from_millis(3)),
                        Err(error) => panic!("{error}"),
                    }
                };
                let (mut core, _) = load_persisted(&dir).unwrap();
                grants += usize::from(llm::budget::test_charge(&mut core, &dir));
            }
            return grants.to_string();
        }
        Action::Answer | Action::Mute => {
            return match answer(profile, matches!(req.action, Action::Mute)) {
                Ok(true) => "answered".into(),
                Ok(false) => "retired".into(),
                Err(e) if e.is::<lease::Busy>() => "busy".into(),
                Err(e) => panic!("{e}"),
            };
        }
        _ => {}
    }

    let (dir, _lease) = match lease::acquire(profile) {
        Ok(profile) => profile,
        Err(error) if error.is::<lease::Busy>() => return "busy".into(),
        Err(error) => panic!("{error}"),
    };
    if matches!(req.action, Action::Conflicted | Action::BatchBlocked) {
        let error = load_persisted(&dir).err().expect("conflict must prevent startup");
        let expected = if matches!(req.action, Action::BatchBlocked) { "batch.json" } else { ".kvba-resolution.json" };
        assert!(error.to_string().contains(expected), "{error}");
        return "preserved".into();
    }
    let (mut core, blocked) = load_persisted(&dir).unwrap();
    assert!(blocked.is_empty());
    match req.action {
        Action::TimedWrite | Action::Inspect => timer::run(req, &dir, &mut core),
        #[cfg(not(windows))]
        Action::Deferred => auxiliary::deliver(&dir, &mut core),
        Action::Insert => {
            core.settings.p0_replace_queue = true;
            queue::test_insert(&mut core, &dir, incoming("new")).unwrap();
            "inserted".into()
        }
        Action::Count => {
            core.stats.answers += 1;
            queue::save_metrics(&dir, &mut core);
            assert!(core.card_files.warning().is_none());
            "counted".into()
        }
        Action::Restart => format!("{}:{}:{}", core.history.len(), core.queue.len(), core.stats.answers),
        Action::Log => {
            append_log(&dir.join("decision-log.jsonl"), &VecDeque::from([1, 23]), 4).unwrap();
            "logged".into()
        }
        _ => unreachable!(),
    }
}

fn prompt(id: usize) -> String {
    format!("start-{id}\n{}\nend-{id}", format!("消息{id}").repeat(16384))
}

const ID: &str = "answer-me";
const ANSWER: &str = "不满意，保留回答并核对计数";

#[cfg(windows)]
fn answer(dir: &Path, mute: bool) -> anyhow::Result<bool> {
    let (app, state) = desktop::try_open(dir)?;
    let archived = state.core.lock().history.iter().any(|c| c.id == ID);
    let result = if mute {
        queue::queue_mute_theme(app.state(), ID.into())
    } else {
        queue::queue_answer(app.state(), ID.into(), ANSWER.into()).map(drop)
    };
    assert_eq!(result.is_err(), archived, "{result:?}");
    Ok(result.is_ok())
}

#[cfg(not(windows))]
fn answer(dir: &Path, mute: bool) -> anyhow::Result<bool> {
    let (data, _lease) = lease::acquire(dir)?;
    let (mut core, _) = load_persisted(&data).unwrap();
    let archived = core.history.iter().any(|c| c.id == ID);
    let result = queue::test_answer(&mut core, &data, ID, (!mute).then_some(ANSWER));
    assert_eq!(result.is_err(), archived, "{result:?}");
    Ok(result.is_ok())
}

fn assert_clean(dir: &Path) {
    let names = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect_vec();
    assert!(names.iter().all(|name| !name.ends_with(".tmp") && name != ".kvba-resolution.json"), "{names:?}");
}

// All workers load the same physical profile. Keep the winner inside the
// commit until every contender has attempted to enter. Then kill it.
#[test]
fn one_writer_survives_a_race_and_the_next_process_recovers_after_a_kill() {
    let mut lab = Lab::new();
    let mut winners = vec![];
    for mut p in lab.start(Action::Count, Some(("stats.json", "replaced")), 6) {
        if p.wait(Some(PAUSED)) {
            winners.push(p);
        } else {
            assert_eq!(p.finish(), "busy");
        }
    }
    assert_eq!(winners.len(), 1);
    let owner = winners.pop().unwrap();
    // The failed open must not inspect or sweep the active owner's work.
    let pending = lab.profile().join(format!(".kvba.{}.tmp", uuid::Uuid::new_v4().simple()));
    fs::write(&pending, b"live").unwrap();
    assert_eq!(lab.one(Action::Restart, None).finish(), "busy");
    assert_eq!(lab.one(Action::Snapshot(None), None).finish(), "busy");
    assert!(!lab.profile().join("projects").exists());
    for action in [Action::Configure, Action::Provider] {
        assert_eq!(lab.one(action, None).finish(), "busy");
    }
    assert!(!lab.profile().join("secrets.enc").exists());
    assert!(!lab.profile().join("settings.json").exists());
    assert_eq!(fs::read(&pending).unwrap(), b"live");
    owner.kill_paused();
    assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:1");
    assert!(!pending.exists());
    assert_eq!(lab.one(Action::Count, None).finish(), "counted");
    assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:2");
    assert_clean(&lab.profile());
    println!("concurrent=6 writers=1 refused=5 active_cleanup=blocked killed=1 reopened=2 counter=2");
    report();
}

// On Unix creation is a hard link followed by unlink. Neither standalone
// writer goes through the desktop's startup sweep. A stale first publisher
// has to finish retiring the staging name without replacing the winner.
#[cfg(unix)]
fn interrupted_links() {
    use std::os::unix::fs::MetadataExt;

    let mut lab = Lab::new();
    let file = lab.profile().join("projects").join(KEY).join(store::COGNITION_FILE);
    lab.interrupt(Action::Snapshot(None), store::COGNITION_FILE, "linked");
    let committed = fs::read(&file).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().nlink(), 2);
    assert_eq!(lab.one(Action::Snapshot(None), None).finish(), "stale");
    assert_eq!(fs::metadata(&file).unwrap().nlink(), 1);
    assert_eq!(fs::read(&file).unwrap(), committed);
    assert_clean(file.parent().unwrap());

    let bad = b"{interrupted";
    let name = format!("settings.invalid-{}.json", short_id(bad, 16));
    let backup = lab.profile().join(&name);
    fs::write(lab.profile().join("settings.json"), bad).unwrap();
    lab.interrupt(Action::Configure, &name, "linked");
    assert_eq!(fs::metadata(&backup).unwrap().nlink(), 2);
    assert_eq!(lab.one(Action::Configure, None).finish(), "written");
    assert_eq!(fs::metadata(&backup).unwrap().nlink(), 1);
    assert_eq!(fs::read(backup).unwrap(), bad);
    assert_eq!(crate::settings::load_settings(&lab.profile()).unwrap().daily_budget, 137);
    assert_clean(&lab.profile());
}

fn same_base(lab: &mut Lab, rounds: usize) {
    #[cfg(unix)]
    interrupted_links();
    let dir = lab.profile().join("projects").join(KEY);
    let mut base = None;
    for _ in 0..rounds {
        let results = lab.start(Action::Snapshot(base.clone()), None, 6).into_iter().map(Process::finish).collect_vec();
        let winners = results.iter().filter(|s| s.as_str() != "busy" && s.as_str() != "stale").collect_vec();
        assert_eq!(winners.len(), 1, "{results:?}");
        let persisted = store::load(&dir, KEY).unwrap().unwrap();
        assert_eq!(winners[0], &persisted.snapshot_id);
        COUNTS.with_borrow_mut(|c| {
            c.candidates += results.len();
            c.winners += winners.len();
        });
        base = Some(persisted.snapshot_id);
    }
    let mut staged = lab.one(Action::Snapshot(base.clone()), Some((store::COGNITION_FILE, "synced")));
    assert!(staged.wait(Some(PAUSED)));
    assert_eq!(lab.one(Action::Snapshot(base.clone()), None).finish(), "busy");
    staged.kill_paused();
    assert_eq!(store::restore(&dir, KEY).unwrap().unwrap().snapshot_id, base.as_deref().unwrap());
    assert_clean(&dir);
    lab.interrupt(Action::Snapshot(base.clone()), store::COGNITION_FILE, "replaced");
    let next = store::restore(&dir, KEY).unwrap().unwrap().snapshot_id;
    assert_ne!(Some(next.as_str()), base.as_deref());
    assert_eq!(lab.one(Action::Snapshot(base), None).finish(), "stale");
    assert_eq!(store::load(&dir, KEY).unwrap().unwrap().snapshot_id, next);
    assert_clean(&dir);
    println!("snapshot races={rounds} candidates={} winners={rounds} killed=2 stale=refused", rounds * 6);
}

fn parallel_writes(lab: &mut Lab, rounds: usize) {
    let attempts = 4 * rounds;
    let limit = (attempts * 3 + 1) as u64;
    crate::settings::save_settings(&lab.profile(), &Settings { daily_budget: limit, ..Default::default() }).unwrap();
    let granted: u64 = lab.start(Action::Budget(attempts), None, 6).into_iter().map(|p| p.finish().parse::<u64>().unwrap()).sum();
    let counter = read_json::<DailyBudget>(lab.profile().join("budget.json")).unwrap();
    let requests = (attempts * 6) as u64;
    assert_eq!((granted, counter.used, counter.rejected), (limit, limit, requests - limit));
    COUNTS.with_borrow_mut(|c| {
        c.granted += granted;
        c.rejected += counter.rejected;
    });
    println!("independent budget opens={requests} workers=6 granted={granted} rejected={}", counter.rejected);
    let prompt_file = lab.profile().join(".kvba/next-prompt.md");
    fs::create_dir_all(prompt_file.parent().unwrap()).unwrap();
    fs::write(&prompt_file, "prior\n").unwrap();
    let mut total = 0;
    let mut ids = Vec::new();
    for _ in 0..rounds {
        for p in lab.start(Action::Prompt, None, 6) {
            let message = prompt(p.id);
            total += message.len();
            ids.push(p.id);
            assert_eq!(p.finish(), "appended");
        }
    }
    let text = fs::read_to_string(prompt_file).unwrap();
    assert!(text.starts_with("prior\n"));
    assert_eq!(text.matches("\n## ").count(), ids.len());
    for id in &ids {
        assert_eq!(text.matches(&prompt(*id)).count(), 1);
    }
    COUNTS.with_borrow_mut(|c| c.prompts += ids.len());
    println!("prompt blocks={} payload_bytes={total} prior=preserved", ids.len());
}

fn interrupted_migration() {
    for before in [true, false] {
        let mut lab = Lab::new();
        let dir = lab.profile().join("projects").join(KEY);
        fs::create_dir_all(&dir).unwrap();
        let mut original = json!(store::CognitionSnapshot::new(KEY, vec![], vec![]));
        original["schemaVersion"] = 2.into();
        original["legacyNote"] = "kept in the backup".into();
        let bytes = serde_json::to_vec_pretty(&original).unwrap();
        let name = format!("cognition.v2-{}.json", short_id(&bytes, 16));
        let file = dir.join(store::COGNITION_FILE);
        fs::write(&file, &bytes).unwrap();
        let phase = if before { "synced" } else { "replaced" };
        lab.interrupt(Action::Restart, &name, phase);
        assert_eq!(fs::read(&file).unwrap(), bytes);
        assert_eq!(dir.join(&name).exists(), !before);
        lab.interrupt(Action::Restart, store::COGNITION_FILE, phase);
        assert_eq!(fs::read(dir.join(&name)).unwrap(), bytes);
        assert_eq!(fs::read(&file).unwrap() == bytes, before);
        for _ in 0..2 {
            assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:0");
            let now = read_json::<Value>(&file).unwrap();
            assert_eq!(now["schemaVersion"], store::COGNITION_SCHEMA_VERSION);
            assert_eq!(now["snapshotId"], original["snapshotId"]);
            assert_eq!(fs::read(dir.join(&name)).unwrap(), bytes);
            assert_clean(&dir);
        }
        COUNTS.with_borrow_mut(|c| c.migrations += 1);
    }
    println!("migration interrupted_backup=2 interrupted_publication=2 killed=4 original_bytes_preserved=2");
}

#[cfg(windows)]
fn turn(profile: &Path, n: usize) {
    use crate::events::{ExecutionEvidence, SCHEMA};
    let (_app, state) = desktop::open(profile);
    let path = temporary_checkout();
    let (hold, wait) = tokio::sync::oneshot::channel();
    state.core.lock().project_live(&path).completion = Some(wait);
    let event = NormalizedEvent {
        schema: SCHEMA.into(),
        project_path: path.clone(),
        session_id: "red-green".into(),
        emitter: "qoder-hook".into(),
        ts: 1_700_000_010 + n as i64,
        ..Default::default()
    };
    let execution = ExecutionEvidence {
        id: format!("command-{n}"),
        command: "npm test".into(),
        cwd: format!("{path}/{}", if n == 1 { "desktop" } else { "web" }),
        exit_code: Some(if n == 0 { 1 } else { 0 }),
        result_source: "adapter".into(),
        ..Default::default()
    };
    let tool = NormalizedEvent { id: format!("check-{n}"), event_type: "tool.completed".into(), execution: Some(execution), ..event.clone() };
    let end = NormalizedEvent { id: format!("end-{n}"), event_type: "turn.ended".into(), ..event };
    assert!(EventStore::ingest(&state, tool).unwrap().is_some());
    BOUNDARY.store(true, std::sync::atomic::Ordering::Release);
    assert!(EventStore::ingest(&state, end).unwrap().is_some());
    drop(hold);
}

#[cfg(windows)]
static BOUNDARY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
fn temporary_checkout() -> String {
    let path = std::env::current_dir().unwrap().join("fixture");
    for subdir in ["web", "desktop"] {
        fs::create_dir_all(path.join(subdir)).unwrap();
    }
    path.canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/")
}

#[cfg(windows)]
fn interrupted_evidence() {
    desktop::interrupted_ack();
    desktop::interrupted_handoff();
    let mut missing = Lab::new();
    missing.interrupt(Action::Turn(0), "events.log", "synced");
    assert_eq!(missing.one(Action::Restart, None).finish(), "0:0:0");
    let (core, _) = load_persisted(&missing.profile()).unwrap();
    assert_eq!(core.projects.len(), 1);
    let live = core.projects.values().next().unwrap();
    assert_eq!(live.events.len(), 1);
    assert!(live.work_units.is_empty());

    let mut lab = Lab::new();
    for n in 0..3 {
        lab.interrupt(Action::Turn(n), "events.log", "replaced");
        // First the app is killed after acknowledging a boundary. Recovery
        // is killed before and after the snapshot swap, then restarted twice.
        for point in ["synced", "replaced"] {
            lab.interrupt(Action::Restart, store::COGNITION_FILE, point);
        }
        assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:0");
        let (data, _writer) = lease::acquire(&lab.profile()).unwrap();
        let (core, blocked) = load_persisted(&data).unwrap();
        assert!(blocked.is_empty());
        assert_eq!(core.projects.len(), 1);
        let (key, live) = core.projects.iter().next().unwrap();
        assert_eq!(live.work_units.len(), n + 1);
        let dir = data.join("projects").join(key);
        let snap = store::load(&dir, key).unwrap().unwrap();
        assert_eq!(snap.work_units.len(), n + 1);
        assert_eq!(snap.unresolved().groups.len(), usize::from(n < 2));
        assert_eq!(snap.work_units[0].tests[0].status, TestStatus::Failed);
        for (i, unit) in snap.work_units.iter().enumerate() {
            assert_eq!(unit.events, [format!("check-{i}"), format!("end-{i}")]);
        }
        assert_clean(&dir);
    }
    println!("event journal killed=10 uncommitted_turns=0 restored_turns=3 unresolved=1,1,0 duplicate_turns=0");
}

fn interrupted_logs() {
    for phase in ["synced", "replaced"] {
        let mut lab = Lab::new();
        let log = lab.profile().join("decision-log.jsonl");
        fs::write(&log, b"1\n").unwrap();
        lab.interrupt(Action::Log, "decision-log.jsonl", phase);
        assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:0");
        assert_eq!(fs::read_to_string(log).unwrap(), if phase == "synced" { "1\n" } else { "1\n23\n" });
        assert_clean(&lab.profile());
    }
    println!("decision log killed=2 torn_lines=0");
}

fn interrupted_vault() {
    for phase in ["staged", "linked"] {
        let mut lab = Lab::new();
        let vault = lab.root.path().join("vault");
        fs::create_dir(&vault).unwrap();
        lab.interrupt(Action::Vault, "vault-note.md", phase);
        let note = PathBuf::from(lab.one(Action::Vault, None).finish());
        assert!(note.canonicalize().unwrap().starts_with(vault.canonicalize().unwrap()));
        assert_eq!(note.extension().unwrap(), "md");
        let published = fs::read(&note).unwrap();
        assert!(!published.is_empty());
        assert_eq!(PathBuf::from(lab.one(Action::Vault, None).finish()), note);
        assert_eq!(fs::read(&note).unwrap(), published);
        let entries = fs::read_dir(note.parent().unwrap()).unwrap().map(|e| e.unwrap().path()).collect_vec();
        assert_eq!(entries, [note]);
        assert_clean(&lab.profile());
    }
    println!("vault killed=2 restarts=4 duplicate_notes=0 pending_receipts=0");
}

fn recovery_round() {
    auxiliary::interrupt_writes();
    interrupted_migration();
    interrupted_vault();
    #[cfg(windows)]
    interrupted_evidence();
    cards::interrupt_writes();
    interrupted_logs();
}

#[test]
#[ignore = "starts isolated test workers and terminates them at selected persistence checkpoints"]
fn crash_recovery() {
    same_base(&mut Lab::new(), 3);
    parallel_writes(&mut Lab::new(), 2);
    recovery_round();
    report();
}

#[test]
#[ignore = "extended multi-process writer stress run using only synthetic profiles"]
fn stress_writers() {
    same_base(&mut Lab::new(), 16);
    parallel_writes(&mut Lab::new(), 16);
    for iteration in 1..=4 {
        recovery_round();
        println!("completed recovery iteration={iteration}");
    }
    report();
}

#[test]
#[ignore = "interrupt synthetic writes without selecting a file or a publication checkpoint"]
fn timed_restarts() {
    timer::exercise();
}
