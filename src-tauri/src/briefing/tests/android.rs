//! Explicit USB acceptance only. The test has no access to production books.
use super::*;
use std::io::Write;
use std::process::{Command, Stdio};

struct Usb {
    serial: String,
    remote: String,
}

impl Usb {
    fn open(port: u16) -> Self {
        let serial = std::env::var("KVBA_ANDROID_SERIAL").expect("specify one authorized USB device");
        assert!(!serial.is_empty());
        let remote = format!("tcp:{port}");
        let result = Command::new("adb").args(["-s", &serial, "reverse", "--no-rebind", "tcp:17864", &remote]).status().unwrap();
        assert!(result.success(), "phone port unavailable, existing mappings are not replaced");
        Self { serial, remote }
    }

    fn shell(&self, script: &str) -> String {
        // Send the disposable test secret via stdin, never in the host command
        // line, terminal output or test failure messages.
        let mut process = Command::new("adb")
            .args(["-s", &self.serial, "shell", "-T"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        writeln!(process.stdin.take().unwrap(), "{script}").unwrap();
        let result = process.wait_with_output().unwrap();
        assert!(result.status.success(), "phone shell command failed");
        String::from_utf8(result.stdout).expect("UTF-8 response")
    }

    fn get(&self, url: &str, etag: Option<&str>, status: u16) -> String {
        let conditional = etag.map(|tag| format!("-H 'If-None-Match: {tag}'")).unwrap_or_default();
        let response = self.shell(&format!("curl -si --noproxy '*' --max-time 8 {conditional} '{url}'"));
        assert!(response.starts_with(&format!("HTTP/1.1 {status} ")), "expected HTTP {status}");
        response
    }
}

impl Drop for Usb {
    fn drop(&mut self) {
        let adb = || {
            let mut cmd = Command::new("adb");
            cmd.args(["-s", &self.serial, "reverse"]);
            cmd
        };
        if let Ok(list) = adb().arg("--list").output()
            && String::from_utf8_lossy(&list.stdout).lines().any(|line| line.trim_end().ends_with(&format!(" tcp:17864 {}", self.remote)))
        {
            let _ = adb().args(["--remove", "tcp:17864"]).status();
        }
    }
}

fn step(interactive: bool, message: &str) {
    println!("{message}");
    if interactive {
        println!("Check the local RSS reader, then press Enter to continue.");
        assert!(std::io::stdin().read_line(&mut String::new()).unwrap() > 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an explicitly selected Android device with adb reverse and curl"]
async fn usb_reader() {
    let interactive = std::env::var("KVBA_READER_PROMPT").as_deref() == Ok("1");
    let dir = tempfile::tempdir().unwrap();
    let service = Arc::new(Briefings::default());
    let mut s = snap(vec![unit(1, "private/login.rs"), unit(2, "README.md")]);
    let now = Utc::now().timestamp();
    for (index, u) in s.work_units.iter_mut().enumerate() {
        u.start_at = now - 360;
        u.end_at = now - 180 + index as i64 * 60;
    }
    add_check(&mut s.work_units[0], TestStatus::Unknown);
    let p = project_for(&service, &dir, &s);
    confirm(&p, Proposal::Preferences { preferences: Preferences { alias: "KVBA 试读".into(), timezone: String::new(), learning: false } });
    let basic = confirm(&p, Proposal::Rss).unwrap();
    let issued = reader::issue_link(&p);
    let url = issued.link.unwrap().text;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let usb = Usb::open(listener.local_addr().unwrap().port());
    let server = tokio::spawn(async move { axum::serve(listener, rss::router(service)).await.unwrap() });
    let first = usb.get(&url, None, 200);
    assert!(first.contains("结果未知") && !first.contains(SECRET) && !first.contains("/feeds/"));
    assert_eq!(first.matches("<item>").count(), 2);
    let etag = first
        .lines()
        .find_map(|line| line.strip_prefix("etag: "))
        .unwrap()
        // Windows adb can translate a phone's CRLF into CR CR LF.
        .trim_end();
    assert!(etag.len() == 66 && etag.starts_with('"') && etag.ends_with('"') && model::hex(&etag[1..65], 64));
    usb.get(&url, Some(etag), 304);
    let feed_id = p.view().unwrap().rss.as_ref().unwrap().id.clone();
    let base = format!("http://{}", rss::ADDRESS);
    let feed = format!("{base}/feeds/{feed_id}");
    usb.get(&feed, None, 401);
    assert!(usb.shell(&format!("curl -si --noproxy '*' --max-time 8 -u 'kvba:{basic}' '{feed}'")).contains("KVBA 试读"));
    usb.get(&format!("{base}/kvba/events"), None, 404);
    if interactive {
        // The disposable URL stays in the temporary test directory. No app
        // is opened; subscription and removal are manual in a local account.
        let file = dir.path().join("rss.txt");
        std::fs::write(&file, &url).unwrap();
        println!("Temporary fictional feed URL file: {}", file.display());
    }
    step(interactive, "Initial feed: 2 entries. GET 200, conditional 304, anonymous 401, ingestion absent.");
    let update = |snapshot: &CognitionSnapshot| {
        cognition_store::save(&p.directory, KEY, snapshot).unwrap();
        p.refresh().unwrap();
    };
    s.work_units[0].change_set.files[0].additions += 5;
    s.saved_at = Utc::now().timestamp_millis();
    update(&s);
    let edited = usb.get(&url, Some(etag), 200);
    assert!(edited.contains("+7"));
    assert_eq!(edited.matches("<item>").count(), 2);
    step(interactive, "Ordinary edit: 2 entries, +7 lines in the current feed.");
    let mut extra = unit(3, "ui/app.vue");
    extra.start_at = now - 60;
    extra.end_at = now;
    s.work_units.push(extra);
    update(&s);
    assert_eq!(usb.get(&url, None, 200).matches("<item>").count(), 3);
    step(interactive, "New topic: 3 entries including a UI change.");
    s.work_units[0].tests[0].status = TestStatus::Failed;
    s.saved_at = Utc::now().timestamp_millis();
    update(&s);
    let corrected = usb.get(&url, None, 200);
    assert!(corrected.contains("更正") && corrected.contains("失败"));
    assert_eq!(corrected.matches("<item>").count(), 4);
    step(interactive, "Synthetic failure: 4 entries including 1 independent correction.");
    p.apply(Action::Revoke { id: issued.id }).unwrap();
    usb.get(&url, Some(etag), 404);
    step(interactive, "Revoked URL: 404. Remove the test subscription if added.");
    server.abort();
}
