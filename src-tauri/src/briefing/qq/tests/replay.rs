//! Optional, read-only acceptance against an explicitly selected local snapshot.
//! Print only closed question text, no project identity, paths, names or keys.
use super::*;

#[tokio::test]
#[ignore = "requires KVBA_REVIEW_PROJECT and KVBA_REVIEW_DATA pointing to the linked project and the local app data directory"]
async fn linked_questions_read_only() {
    let path = std::env::var("KVBA_REVIEW_PROJECT").unwrap();
    let key = project_key(&path);
    let dir = PathBuf::from(std::env::var_os("KVBA_REVIEW_DATA").unwrap()).join("projects").join(&key);
    let snapshot = cognition_store::load(&dir, &key).unwrap().unwrap();
    let mut book = Book::new(&key);
    book.preferences.alias = "测试项目".into();
    book.items = model::rebuild(&snapshot, &[], None);
    let mut recovered = BTreeMap::new();
    for window in recovery::candidates(snapshot.work_units.iter(), &key) {
        if let Some(mut page) = review::committed(&path, &window).await {
            page.present();
            println!("recovered {} commits, {} findings", page.committed.as_ref().unwrap().count, page.items.len());
            for focus in page.focus.iter().flatten() {
                println!("card {}", focus.question);
            }
            recovered.insert(window.id, page);
        }
    }
    book.questions = questions(&snapshot, &recovered);
    assert!(!book.questions.is_empty());
    let identity = Identity::desktop();
    let mut session = Session::confirm(&key, identity.clone()).unwrap();
    let now = Utc::now();
    for command in ["最近简报", "详情1", "详情2", "详情3"] {
        let reply = session.reply(&identity, &book, command, now).unwrap();
        assert!(reply.len() <= 4000);
        println!("{reply}");
    }
}
