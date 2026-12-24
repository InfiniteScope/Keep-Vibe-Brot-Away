//! Repeatable local diagnostic. No checkout, IPC, network or user data.
//! Keep machine-dependent timing out of assertions.
use super::*;
use std::time::Instant;

const DAY: i64 = 86_400;
const RUNS: usize = 5;

// One callback per directory can fill a turn even in a small repository.
// Keep the execution scopes distinct and out of the serialized command text.
#[test]
fn a_dense_turn_keeps_every_directory_with_its_own_result() {
    let mut s = snapshot();
    let mut batch = turn(0, 0, 0);
    for n in 1..199 {
        let u = turn(n, n, i32::from(n >= 100));
        batch.events.extend(u.events);
        batch.executions.extend(u.executions);
        batch.tests.extend(u.tests);
        batch.end_at = u.end_at;
    }
    s.work_units.push(batch);
    let start = Instant::now();
    let view = s.handoff(Period::Checkpoint, true, true, NOW + 10 * DAY);
    println!("199 checks, handoff construction {:?}", start.elapsed());
    let passed = view["passed"].as_array().unwrap();
    let failed = view["pending"][0]["evidence"].as_array().unwrap();
    assert_eq!((passed.len(), failed.len()), (100, 99));
    for n in 0..199 {
        let suffix = format!("/module-{n}");
        if n < 100 {
            let label = format!("{suffix}。");
            assert!(passed.iter().any(|p| p["detail"].as_str().unwrap().contains(&label)));
        } else {
            assert!(failed.iter().any(|p| p["label"].as_str().unwrap().ends_with(&suffix)));
        }
    }
    let wire = view.to_string();
    assert!(!wire.contains("C:/local") && !wire.contains("--filter"));
}

struct Load {
    scopes: u32,
    failed: u32,
    files: usize,
    constraints: usize,
    accepted: usize,
    links: usize,
}

fn turn(index: u32, scope: u32, code: i32) -> WorkUnit {
    let mut u = unit(index + 1, code);
    u.end_at = NOW + i64::from(index / 20) * DAY + i64::from(index % 20 + 1) * 1_800;
    u.start_at = u.end_at - 30;
    u.executions[0].cwd = format!("C:/local/module-{scope}");
    u.executions[0].started_at = u.start_at;
    u.executions[0].ended_at = u.end_at;
    u
}

impl Load {
    fn fixture(&self) -> CognitionSnapshot {
        let mut s = snapshot();
        let mut inventory = candidate(false);
        for n in 1..self.files {
            let path = format!("src/module_{n}/lib.rs");
            inventory.files.insert(path.clone(), review::fingerprint(&path));
        }
        apply(&mut s, inventory, NOW + 1);
        for n in 0..self.constraints {
            s.decide(entry(Kind::Constraint, &format!("核对模块 {n} 的收件人范围")), NOW + 2).unwrap();
        }
        s.acknowledge(&VecDeque::from([s.point(NOW + 3)]), s.project.revision, NOW + 3).unwrap();
        let mut live = ProjectLive::default();
        live.restore_snapshot(s);
        // Three passes through the same set of directories. One daily
        // checkpoint every 20 turns, with the same command in every scope.
        for index in 0..self.scopes * 3 {
            let scope = index % self.scopes;
            let u = turn(index, scope, i32::from(scope < self.failed));
            assert!(live.record(&u, &[]));
            if index % 20 == 19 {
                let mut dated = live.snapshot(KEY);
                dated.changed(u.end_at);
                live.restore_snapshot(dated);
            }
        }
        let mut s = live.snapshot(KEY);
        let at = s.work_units.last().unwrap().end_at + 1;
        let issues = s.issues();
        assert_eq!(issues.len(), self.failed as usize);
        for issue in issues.into_iter().rev().take(self.accepted) {
            let mut accept = entry(Kind::Accept, "");
            accept.subject = Some(issue.id);
            s.decide(accept, at).unwrap();
        }
        for proof in s.passes().into_iter().take(self.links) {
            let mut link = entry(Kind::Link, "");
            link.subject = Some(proof.id);
            s.decide(link, at).unwrap();
        }
        s
    }

    fn measure(&self) {
        let mut s = self.fixture();
        let turns = self.scopes * 3;
        let at = s.project.timeline.updated + 1;
        let dir = tempfile::tempdir().unwrap();
        storage::persist(dir.path(), &s, None).unwrap();
        let disk_bytes = fs::metadata(dir.path().join(store::COGNITION_FILE)).unwrap().len();
        let mut view_ms = [0.; RUNS];
        let mut persist_ms = [0.; RUNS];
        let mut restore_ms = [0.; RUNS];
        let project = |s: &CognitionSnapshot| s.project_view(Period::Checkpoint, true, true, at);
        let (expected, point) = project(&s);
        let pending = expected["pending"].as_array().unwrap();
        assert_eq!(pending.len(), self.failed as usize);
        assert_eq!(pending.iter().filter(|i| i["accepted"] == true).count(), self.accepted);
        assert_eq!(expected["passed"].as_array().unwrap().len(), (self.scopes - self.failed) as usize);
        assert_eq!(expected["decisions"].as_array().unwrap().len(), self.constraints + self.links + self.accepted);
        assert_eq!(point.pending.len(), pending.len());
        assert_eq!(point.files.len(), self.files);
        assert_eq!(s.work_units.len(), workunit::WORKUNIT_KEEP);
        assert_eq!(s.project.timeline.daily.len(), (turns as usize / 20).min(32));
        assert!(s.project.cursor.is_some());
        assert_eq!(expected["comparison"]["complete"], true);
        let month = s.handoff(Period::Month, true, true, at);
        assert_eq!(month["comparison"]["complete"], turns > 30 * 20);
        assert_eq!(month["acknowledgedVersion"], expected["acknowledgedVersion"]);
        let first_day = (turns / 20).saturating_sub(31);
        let since = turn(first_day * 20 + 19, 0, 0).end_at;
        assert_eq!(month["comparison"]["since"], since);
        assert_eq!(month["pending"], expected["pending"]);
        let wire = serde_json::to_string(&expected).unwrap();
        assert!(!wire.contains("--filter") && !wire.contains("内网原文"));
        for n in 0..RUNS {
            let previous = std::mem::replace(&mut s.snapshot_id, uuid::Uuid::new_v4().to_string());
            let start = Instant::now();
            storage::persist(dir.path(), &s, Some(&previous)).unwrap();
            persist_ms[n] = start.elapsed().as_secs_f64() * 1000.;
            let start = Instant::now();
            let restored = store::restore(dir.path(), KEY).unwrap().unwrap();
            restore_ms[n] = start.elapsed().as_secs_f64() * 1000.;
            assert!(restored == s, "round trip changed snapshot");
            let start = Instant::now();
            let (view, mark) = project(&restored);
            view_ms[n] = start.elapsed().as_secs_f64() * 1000.;
            assert!(view == expected && mark == point, "round trip changed the projected state");
        }
        let median = |mut values: [f64; RUNS]| {
            values.sort_by(f64::total_cmp);
            values[RUNS / 2]
        };
        println!(
            "turns={turns} scopes={} pending={} accepted={} decisions={} days={} files={} disk_bytes={disk_bytes} view_bytes={} median_ms(n={RUNS}) project_view={:.2} persist={:.2} restore={:.2}",
            self.scopes,
            pending.len(),
            self.accepted,
            point.decisions.len(),
            s.project.timeline.daily.len(),
            point.files.len(),
            wire.len(),
            median(view_ms),
            median(persist_ms),
            median(restore_ms)
        );
        // The first failed directory has already left the raw window in the
        // larger case. A new pass after restore must clear only its own row.
        let mut live = ProjectLive::default();
        live.restore_snapshot(store::restore(dir.path(), KEY).unwrap().unwrap());
        let first = &live.project.checks.groups[0];
        assert_eq!(first.unit, turn(0, 0, 1).id);
        let mut untouched = point.pending;
        assert!(untouched.remove(&first.brief_id).unwrap().accepted);
        assert!(live.record(&turn(turns, 0, 0), &[]));
        let after = live.snapshot(KEY);
        let (view, updated) = after.project_view(Period::Checkpoint, true, true, after.work_units.last().unwrap().end_at);
        assert!(updated.pending == untouched, "rechecking one directory altered other scopes");
        let remaining = view["pending"].as_array().unwrap();
        assert_eq!(remaining.len(), pending.len() - 1);
        assert_eq!(remaining.iter().filter(|i| i["accepted"] == true).count(), self.accepted - 1);
        assert_eq!(view["acknowledgedVersion"], expected["acknowledgedVersion"]);
    }
}

#[test]
#[ignore = "manual diagnostics with synthetic histories and temporary disk snapshots"]
fn measure_handoff_round_trips() {
    Load { scopes: 40, failed: 8, files: 12, constraints: 3, accepted: 4, links: 4 }.measure();
    Load { scopes: 240, failed: 120, files: 96, constraints: 12, accepted: 80, links: 24 }.measure();
}
