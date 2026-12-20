//! Reproducible, read-only history evaluation. No checkout, script execution,
//! access to the running app or contact with readers or other repositories.
use super::*;

const END: &str = "b4dca29a8378698b48ff240e961f902bb41b920e";

pub(crate) async fn at(sha: &str) -> Inventory {
    let listing = git::bounded("..", &["ls-tree", "-r", "-z", "--full-tree", sha], &[], LIST_BYTES, 5).await.unwrap();
    let names = listing.split(|&b| b == 0).filter_map(|entry| {
        let start = entry.iter().position(|&b| b == b'\t')? + 1;
        (entry.starts_with(b"100644 blob ") || entry.starts_with(b"100755 blob ")).then_some(&entry[start..])
    });
    let (paths, omitted) = candidates(names);
    let input = paths.iter().map(|p| format!("{sha}:{p}\n")).collect::<String>();
    let blobs = git::bounded("..", &["cat-file", "--batch"], input.as_bytes(), BYTES, 5).await.unwrap();
    let mut rest = blobs.as_slice();
    let mut by_path = BTreeMap::new();
    for p in &paths {
        let split = rest.iter().position(|&b| b == b'\n').unwrap();
        let header = std::str::from_utf8(&rest[..split]).unwrap();
        let n = header.split_once(" blob ").unwrap().1.parse::<usize>().unwrap();
        let start = split + 1;
        let bytes = &rest[start..start + n];
        assert_eq!(rest[start + n], b'\n');
        rest = &rest[start + n + 1..];
        by_path.insert(*p, bytes);
    }
    assert!(rest.is_empty());
    let (mut inventory, _) = load(paths, omitted, |path, limit| {
        let bytes = by_path.get(path)?;
        if bytes.len() > limit || bytes.contains(&0) {
            return None;
        }
        Some(std::str::from_utf8(bytes).ok()?.into())
    });
    inventory.head = Some(sha.into());
    inventory
}

#[tokio::test]
#[ignore = "requires 21 local first-parent trees through b4dca29"]
async fn replay_handoff_baselines() {
    let data = git::bounded("..", &["rev-list", "--first-parent", "--max-count=21", END], &[], 2048, 5).await.unwrap();
    let commits = std::str::from_utf8(&data).unwrap().lines().rev().collect_vec();
    assert_eq!(commits.len(), 21);
    let mut prior = BTreeSet::new();
    let mut with_flows = 0;
    let mut transitions = 0;
    for sha in commits {
        let inventory = at(sha).await;
        let id = &sha[..7];
        assert!(!inventory.purpose.is_empty(), "{id} no README or manifest description");
        let caps = inventory.capabilities;
        let keys = caps.keys().cloned().collect::<BTreeSet<_>>();
        let flows = caps.values().filter(|c| c.id.starts_with("flow-")).collect_vec();
        println!("{id} sampled={} omitted={} flows={}", inventory.files.len(), inventory.omitted, flows.len());
        assert!(caps.values().all(|c| !c.evidence.is_empty() && c.evidence.iter().all(|e| inventory.files.contains_key(&e.path))));
        assert!(flows.len() <= 12);
        with_flows += usize::from(!flows.is_empty());
        for c in flows {
            assert!(c.evidence.iter().any(|e| e.kind == "document" && e.line.is_some()));
            assert!(c.evidence.iter().all(|e| e.line.is_some() && matches!(e.kind.as_str(), "document" | "implementation" | "test")));
        }
        if !prior.is_empty() && keys != prior {
            transitions += 1;
        }
        prior = keys;
    }
    assert!(with_flows > 0, "no user actions found in the history");
    println!("20 transitions across 21 snapshots. Capability sets changed in {transitions} transitions.");
}
