use super::*;
use reqwest::header::{CACHE_CONTROL, ETAG, IF_NONE_MATCH, REFERRER_POLICY};
use serde_json::json;

pub(super) fn issue_link(p: &Project) -> rss::Issued {
    let proposal = Proposal::ReaderLink { selected: false, origin: format!("http://{}", rss::ADDRESS) };
    let preview = p.preview(proposal).unwrap();
    assert!(preview["rss"]["path"].as_str().unwrap().ends_with("/private/••••"));
    p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().to_owned() }).unwrap().unwrap()
}

#[test]
fn reader_preview_binds_an_origin_and_never_persists_the_url() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
    for origin in [
        "",
        "//host",
        "file:///c:/",
        "http://192.168.1.4",
        "http://127.0.0.1:17865",
        "https://",
        "https://bad:99999",
        "https://host:0",
        "https://foo:bar@host",
        "https://host?",
        "https://host#secret",
        "https://host/path",
        "https://host/..",
        "https://host\\extra",
        "https://host%2Fpath",
        "https://host\n",
        "https://host//",
        "https://-host",
        "https://a..b",
        "https://127.1",
        "https://0x7f000001",
    ] {
        assert!(p.preview(Proposal::ReaderLink { selected: false, origin: origin.into() }).is_err());
    }
    let proposal = serde_json::from_value(json!({
        "kind": "readerLink", "origin": "https://RSS.example.com:4443/"
    }))
    .unwrap();
    let preview = p.preview(proposal).unwrap();
    assert_eq!(preview["rss"]["path"], "https://rss.example.com:4443/feeds/private/••••");
    assert!(p.view().unwrap().rss.is_none());
    let token = preview["token"].as_str().unwrap().to_owned();
    let issued = p.apply(Action::Confirm { token: token.clone() }).unwrap().unwrap();
    assert!(p.apply(Action::Confirm { token }).is_err());
    assert!(issued.password.is_none());
    let link = issued.link.as_ref().unwrap();
    assert!(link.text.starts_with("https://rss.example.com:4443/feeds/private/"));
    let value = serde_json::to_value(&issued).unwrap();
    assert!(value["link"]["size"].as_i64().unwrap() >= 21);
    assert!(value["link"]["path"].as_str().unwrap().starts_with('M'));
    for text in [fs::read_to_string(p.directory.join(STORE)).unwrap(), p.status(true).unwrap().to_string()] {
        assert!(!text.contains("rss.example.com"));
        assert!(!text.contains(link.text.rsplit('/').next().unwrap()));
        assert!(!text.contains(value["link"]["path"].as_str().unwrap()));
    }
    let limited = p.view().unwrap();
    let mut feed = limited.rss.clone().unwrap();
    for _ in 1..16 {
        feed.issue(clock(), rss::Issue::Basic).unwrap();
    }
    assert!(feed.issue(clock(), rss::Issue::Link(rss::Origin::parse("https://example.org").unwrap())).is_err());
}

#[test]
fn a_short_preview_still_shows_what_to_do_and_which_check_changed() {
    let mut u = unit(1, "login.rs");
    add_check(&mut u, TestStatus::Unknown);
    let mut s = snap(vec![u]);
    let first = model::rebuild(&s, &[], None);
    let sample = rss::sample(&first[0]);
    assert!(sample.starts_with("登录与身份验证\n"));
    assert!(sample.chars().take(48).collect::<String>().contains("核对对应的测试报告"));
    assert_eq!(sample.matches("结果未知").count(), 1);
    s.work_units[0].tests[0].status = TestStatus::Failed;
    let corrected = model::rebuild(&s, &first, None);
    let notice = corrected.iter().find(|item| item.correction_of.is_some()).unwrap();
    let sample = rss::sample(notice);
    let lead = sample.chars().take(48).collect::<String>();
    assert!(lead.starts_with("更正 · 登录与身份验证\n引用的检查中有失败记录。"));
    assert!(lead.contains("查看失败用例") && !lead.contains("brief-"));
    assert!(sample.ends_with(&format!("{}。", first[0].brief_id)));
    let xml = rss::xml("试读", &[notice]);
    let rich = xml.split_once("<content:encoded>").unwrap().1;
    assert_eq!(rich.matches("失败记录").count(), 1);
    assert!(rich.contains("无法判断修改归属"));
}

#[tokio::test]
async fn a_curated_direct_link_tracks_the_same_edition_as_pages_and_keeps_legacy_links() {
    let dir = tempfile::tempdir().unwrap();
    let service = Arc::new(Briefings::default());
    let mut failed = unit(2, "db.rs");
    add_check(&mut failed, TestStatus::Failed);
    let mut data = snap(vec![unit(1, "login.rs"), failed]);
    let p = project_for(&service, &dir, &data);
    let old = issue_link(&p);
    let request = Proposal::ReaderLink { origin: format!("http://{}", rss::ADDRESS), selected: true };
    let preview = p.preview(request).unwrap();
    assert_eq!(preview["rss"]["count"], 1);
    assert_eq!(preview["rss"]["selected"], true);
    assert!(preview["rss"]["sample"].as_str().unwrap().starts_with("Rust 测试失败\n"));
    let issued = p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap().unwrap();
    p.refresh().unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, rss::router(service)).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let fetch = |link: &rss::Issued| client.get(link.link.as_ref().unwrap().text.replace(&format!("http://{}", rss::ADDRESS), &base));
    let first = fetch(&issued).send().await.unwrap();
    assert_eq!(first.headers()[CACHE_CONTROL], "private, no-store");
    let tag = first.headers()[ETAG].clone();
    let book = p.view().unwrap();
    let body = first.text().await.unwrap();
    assert_eq!(body, p.plan(&book, Utc::now()).xml(&book.preferences.alias));
    assert!(body.contains("<title>Rust 测试失败</title>") && !body.contains("登录"));
    assert!(fetch(&old).send().await.unwrap().text().await.unwrap().contains("登录"));
    let settings = || p.preview(Proposal::Preferences { preferences: book.preferences.clone() }).unwrap();
    assert_eq!(settings()["rss"]["selectedCount"], 1);
    data.work_units.push(unit(3, "README.md"));
    cognition_store::save(&p.directory, KEY, &data).unwrap();
    p.refresh().unwrap();
    assert_eq!(fetch(&issued).header(IF_NONE_MATCH, tag).send().await.unwrap().status(), 304);
    p.apply(Action::Revoke { id: issued.id.clone() }).unwrap();
    assert_eq!(fetch(&issued).send().await.unwrap().status(), 404);
    assert_eq!(fetch(&old).send().await.unwrap().status(), 200);
    assert!(settings()["rss"]["selectedCount"].is_null());
    let preview = p.preview(Proposal::ReaderLink { origin: format!("http://{}", rss::ADDRESS), selected: true }).unwrap();
    let issued = p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap().unwrap();
    p.apply(Action::Revoke { id: old.id }).unwrap();
    assert_eq!(settings()["rss"]["selected"], true);
    assert_eq!(settings()["rss"]["count"], 1);
    assert_eq!(fetch(&issued).send().await.unwrap().status(), 200);
    server.abort();
}

#[tokio::test]
async fn reader_links_are_isolated_revocable_and_not_basic_passwords() {
    let dir = tempfile::tempdir().unwrap();
    let service = Arc::new(Briefings::default());
    let p = project_for(&service, &dir, &snap(vec![unit(1, "login.rs")]));
    let password = confirm(&p, Proposal::Rss).unwrap();
    let legacy = fs::read_to_string(p.directory.join(STORE)).unwrap();
    assert!(!legacy.contains("\"kind\":\"basic\""));
    p.refresh().unwrap();
    let issued = issue_link(&p);
    let second = issue_link(&p);
    let mut other = snap(vec![unit(2, "db.rs")]);
    other.project_key = "abcdef0123456789".into();
    other.project.key = other.project_key.clone();
    other.work_units[0].project_id = format!("proj_{}", other.project_key);
    let q = project_for(&service, &dir, &other);
    let other_link = issue_link(&q);
    let before = fs::read(p.directory.join(STORE)).unwrap();
    p.refresh().unwrap();
    let book = p.view().unwrap();
    let feed = book.rss.as_ref().unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, rss::router(service)).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let link = |v: &rss::Issued| v.link.as_ref().unwrap().text.replace(&format!("http://{}", rss::ADDRESS), &base);
    let url = link(&issued);
    let basic = format!("{base}/feeds/{}", feed.id);
    let code = url.rsplit('/').next().unwrap();
    let seen = || p.status(true).unwrap()["rss"]["credentials"][1]["lastFetchedAt"].is_string();
    assert!(!seen());
    assert_eq!(client.head(&url).send().await.unwrap().status(), 200);
    assert!(!seen());
    assert_eq!(client.post(&url).send().await.unwrap().status(), 405);
    assert_eq!(client.get(&basic).basic_auth("kvba", Some(code)).send().await.unwrap().status(), 401);
    for bad in [
        format!("{url}?shared"),
        format!("{url}x"),
        format!("{base}/feeds/private/{password}"),
        format!("{base}/feeds/private/{}", issued.id),
        format!("{base}/feeds/private/%ff"),
    ] {
        let resp = client.get(bad).basic_auth("kvba", Some(&password)).header(IF_NONE_MATCH, "*").send().await.unwrap();
        assert_eq!(resp.status(), 404);
        assert_eq!(resp.headers()[CACHE_CONTROL], "no-store");
        assert_eq!(resp.text().await.unwrap(), "");
    }
    assert!(!seen());
    let first = client.get(&url).send().await.unwrap();
    assert!(seen());
    let tag = first.headers()[ETAG].clone();
    assert_eq!(first.headers()[CACHE_CONTROL], "private, no-store");
    assert_eq!(first.headers()[REFERRER_POLICY], "no-referrer");
    let body = first.text().await.unwrap();
    assert!(body.contains("登录") && !body.contains("数据存储"));
    assert!(!body.contains(code) && !body.contains("/feeds/") && !body.contains(&feed.id));
    assert!(client.get(link(&other_link)).send().await.unwrap().text().await.unwrap().contains("数据存储"));
    let cached = || client.get(&url).header(IF_NONE_MATCH, &tag);
    assert_eq!(cached().send().await.unwrap().status(), 304);
    assert_eq!(before, fs::read(p.directory.join(STORE)).unwrap());
    p.apply(Action::Revoke { id: issued.id.clone() }).unwrap();
    p.refresh().unwrap();
    assert_eq!(cached().send().await.unwrap().status(), 404);
    assert!(!p.fetched.lock().contains_key(&issued.id));
    assert_eq!(client.get(link(&second)).send().await.unwrap().text().await.unwrap(), body);
    assert_eq!(client.get(&basic).basic_auth("kvba", Some(&password)).send().await.unwrap().text().await.unwrap(), body);
    p.apply(Action::DisableRss).unwrap();
    assert_eq!(client.get(link(&second)).send().await.unwrap().status(), 404);
    assert_eq!(client.get(link(&other_link)).send().await.unwrap().status(), 200);
    server.abort();
}

#[test]
fn link_based_readers_identify_new_articles_and_important_corrections() {
    fn links(items: &[model::BriefItem]) -> std::collections::BTreeSet<String> {
        let xml = rss::xml("示例", &items.iter().collect::<Vec<_>>());
        assert!(!xml.contains(SECRET) && !xml.contains("private/"));
        assert!(xml.contains("<content:encoded>") && xml.contains("&lt;strong&gt;下一步"));
        let mut xml = quick_xml::Reader::from_str(&xml);
        let mut links = std::collections::BTreeSet::new();
        let mut item = false;
        use quick_xml::events::Event;
        loop {
            match xml.read_event().unwrap() {
                Event::Start(e) if e.name().as_ref() == b"item" => item = true,
                Event::Start(e) if item && e.name().as_ref() == b"link" => {
                    let value = xml.read_text(e.name()).unwrap();
                    let link = std::str::from_utf8(&value).unwrap();
                    assert!(link.starts_with("https://") && link.contains("#brief-"));
                    assert!(links.insert(link.to_owned()));
                }
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(links.len(), items.len());
        links
    }
    let mut s = snap(vec![unit(1, "private/login.rs"), unit(2, "tests.rs")]);
    let first = model::rebuild(&s, &[], None);
    let initial = links(&first);
    s.work_units[0].change_set.files[0].additions += 2;
    let edited = model::rebuild(&s, &first, None);
    assert_eq!(links(&edited), initial);
    s.work_units.push(unit(3, "README.md"));
    let more = model::rebuild(&s, &edited, None);
    assert_eq!(links(&more).difference(&initial).count(), 1);
    add_check(&mut s.work_units[0], TestStatus::Failed);
    let corrected = model::rebuild(&s, &more, None);
    assert_eq!(links(&corrected).difference(&links(&more)).count(), 1);
    assert_eq!(links(&model::rebuild(&s, &corrected, None)), links(&corrected));
}
