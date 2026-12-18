//! GitHub CLI owns authentication. Only public repository metadata and an
//! encrypted envelope go to the CLI. Never log its stdout/stderr or tokens.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

const CLI: &str = "未找到 GitHub CLI。请安装 gh 并登录 github.com。";
const REQUEST: &str = "GitHub 请求失败。请检查网络、gh 登录状态和目标仓库的读写权限。";
const SITE: &str = "请检查专用仓库的 kvba-site.json，并从 main 根目录启用 GitHub Pages。";
const CONFLICT: &str = "远端简报版本无法核对。已保留远端文件，请检查专用仓库。";

fn cli() -> Result<PathBuf> {
    // A repository being analyzed must not be able to supply its own gh.
    #[cfg(windows)]
    let candidates = [r"C:\Program Files\GitHub CLI\gh.exe", r"C:\Program Files (x86)\GitHub CLI\gh.exe"];
    #[cfg(not(windows))]
    let candidates = ["/usr/bin/gh", "/usr/local/bin/gh", "/opt/homebrew/bin/gh", "/snap/bin/gh"];
    candidates.iter().map(PathBuf::from).find(|p| p.is_file()).ok_or(CLI)
}

async fn api(endpoint: &str, put: Option<Value>) -> Result<Value> {
    let exe = cli()?;
    let mut command = quiet(&exe);
    command
        .current_dir(exe.parent().ok_or(CLI)?)
        .args(["api", "--hostname", "github.com", "--method", if put.is_some() { "PUT" } else { "GET" }, endpoint])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env_remove("GH_DEBUG");
    let input = if let Some(body) = put {
        command.args(["--input", "-"]);
        serde_json::to_vec(&body).map_err(|_| REQUEST)?
    } else {
        Vec::new()
    };
    // A content response has a Base64 wrapper, line breaks and repository metadata.
    let data = capture(command, &input, 4 * super::crypto::MAX_ENVELOPE, 40).await.map_err(|_| CLI)?.ok_or(REQUEST)?;
    serde_json::from_slice(&data).map_err(|_| REQUEST)
}

fn file(json: &Value) -> Result<Vec<u8>> {
    STANDARD.decode(json["content"].as_str().ok_or(REQUEST)?.replace(['\r', '\n'], "")).map_err(|_| REQUEST)
}

queries! { pub(super) site_matches(repo: &str, pages: &Value, marker: &[u8]) -> bool =
    serde_json::from_slice::<Value>(marker).is_ok_and(|v| v == json!({"format":"kvba.pages.v1","encryptedOnly":true}))
        && pages["source"]["branch"] == "main" && pages["source"]["path"] == "/"
        && pages["html_url"].as_str().is_some_and(|url| url.eq_ignore_ascii_case(&super::site_url(repo)));
}

pub(super) async fn preflight(repo: &str) -> Result<()> {
    let pages = api(&format!("repos/{repo}/pages"), None).await?;
    let meta = api(&format!("repos/{repo}/contents/kvba-site.json?ref=main"), None).await?;
    reject_if!(!site_matches(repo, &pages, &file(&meta)?), SITE);
    Ok(())
}

queries! { sha(value: &Value) -> Result<String> = value["sha"].as_str().filter(|s| hex(s, 40)).map(str::to_owned).ok_or(CONFLICT); }

impl Channel {
    pub(super) async fn put(&self, project: &str, seq: u64, encrypted: &[u8]) -> Result<(String, Option<Vec<u8>>)> {
        let endpoint = format!("repos/{}/contents/feeds/{}.json", self.repo, self.id);
        // Attribute to the signed-in GitHub account using its noreply address.
        let user = api("user", None).await?;
        let (id, login) = (user["id"].as_u64().ok_or(REQUEST)?, user["login"].as_str().ok_or(REQUEST)?);
        let identity = json!({"name":login, "email":format!("{id}+{login}@users.noreply.github.com")});
        let mut request = json!({
            "message": "chore: refresh encrypted feed",
            "author": identity, "committer": identity,
            "branch": "main", "content": STANDARD.encode(encrypted),
        });
        when!(let Some(receipt) = &self.receipt => request["sha"] = json!(receipt.sha));
        return_if!(let Ok(reply) = api(&endpoint, Some(request)).await, Ok((sha(&reply["content"])?, None)));
        // A timeout after the server committed is indistinguishable from a
        // failed PUT. Reconcile that exact next version before ever retrying.
        let remote = api(&format!("{endpoint}?ref=main"), None).await?;
        let remote_sha = sha(&remote)?;
        reject_if!(self.receipt.as_ref().is_some_and(|r| r.sha == remote_sha), REQUEST);
        let (n, xml) = self.verify(project, &file(&remote)?).ok_or(CONFLICT)?;
        reject_if!(n != seq, CONFLICT);
        Ok((remote_sha, Some(xml)))
    }
}
