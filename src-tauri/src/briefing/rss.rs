//! A separate read-only listener. No URL credentials, ingest routes or access log.
use std::cmp::Reverse;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use base64::{engine::general_purpose::STANDARD, Engine};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

use super::model::{hex, BriefItem, Time};
use super::{Book, Briefings, Mark};

pub(super) const ADDRESS: &str = "127.0.0.1:17864";
const KEEP: usize = 50;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Credential {
    pub id: String,
    pub issued: Time,
    digest: [u8; 32],
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Feed {
    pub id: String,
    pub credentials: Vec<Credential>,
    // Publication receipts, not read receipts. Fetching a feed is side-effect free.
    pub published: Vec<Mark>,
}

impl Feed {
    pub fn new() -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            credentials: vec![],
            published: vec![],
        }
    }

    pub fn valid(&self) -> bool {
        hex(&self.id, 32)
            && (1..=16).contains(&self.credentials.len())
            && self.credentials.iter().all(|c| hex(&c.id, 32))
    }

    pub fn issue(&mut self, now: Time) -> Result<String, &'static str> {
        if self.credentials.len() >= 16 {
            return Err("订阅凭证已达上限，请先撤销不再使用的凭证。");
        }
        let mut entropy = [0u8; 32];
        rand::rngs::OsRng
            .try_fill_bytes(&mut entropy)
            .map_err(|_| "无法生成安全凭证。")?;
        let password = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(entropy);
        self.credentials.push(Credential {
            id: uuid::Uuid::new_v4().simple().to_string(),
            issued: now,
            digest: *blake3::hash(password.as_bytes()).as_bytes(),
        });
        Ok(password)
    }

    fn permits(&self, headers: &HeaderMap) -> bool {
        let Some((scheme, value)) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split_once(' '))
        else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("Basic") || value.len() > 128 {
            return false;
        }
        let Ok(bytes) = STANDARD.decode(value) else {
            return false;
        };
        let Some(password) = bytes.strip_prefix(b"kvba:") else {
            return false;
        };
        let hash = blake3::hash(password);
        self.credentials
            .iter()
            .any(|c| bool::from(c.digest.ct_eq(hash.as_bytes())))
    }

    pub fn publish(&mut self, items: &[BriefItem], learning: bool) {
        // Select by first publication, retaining the catalogue's priority order.
        let mut recent: Vec<_> = items.iter().filter(|i| !i.learning || learning).collect();
        recent.sort_by_key(|i| Reverse(i.published_at));
        recent.truncate(KEEP);
        self.published = items
            .iter()
            .filter(|i| recent.iter().any(|r| r.brief_id == i.brief_id))
            .map(Mark::from)
            .collect();
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(super) fn xml(alias: &str, items: &[&BriefItem]) -> String {
    let mut text = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\"><channel><title>{} · 项目简报</title>\
         <link>https://github.com/InfiniteScope/Keep-Vibe-Brot-Away</link>\
         <description>项目变化、检查结果与下一步建议</description><language>zh-CN</language>\n",
        escape(alias)
    );
    for item in items {
        text.push_str(&format!(
            "<item><guid isPermaLink=\"false\">{}</guid><pubDate>{}</pubDate><title>{}</title><description>{}</description><category>{}</category></item>\n",
            escape(&item.brief_id), item.published_at.to_rfc2822(), escape(&item.reading().title),
            escape(&item.description()), if item.learning {"学习"} else if item.pending() {"待确认"} else {"项目动态"}
        ));
    }
    text.push_str("</channel></rss>\n");
    text
}

fn serve(book: &Book, feed: &Feed, headers: &HeaderMap) -> Response {
    let items = book.feed_items(feed).collect::<Vec<_>>();
    let body = xml(&book.preferences.alias, &items);
    let tag = format!("\"{}\"", blake3::hash(body.as_bytes()).to_hex());
    let cached = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|v| v == "*" || v.strip_prefix("W/").unwrap_or(v) == tag);
    let common = [
        (header::CACHE_CONTROL, "private, no-cache"),
        (header::VARY, "Authorization"),
        (header::ETAG, tag.as_str()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    if cached {
        (StatusCode::NOT_MODIFIED, common).into_response()
    } else {
        (
            common,
            [(header::CONTENT_TYPE, "application/rss+xml; charset=utf-8")],
            body,
        )
            .into_response()
    }
}

async fn fetch(
    State(service): State<Arc<Briefings>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    for project in service.projects() {
        let Some(book) = project.view() else { continue };
        if let Some(feed) = &book.rss {
            if feed.id == id && feed.permits(&headers) {
                return serve(&book, feed, &headers);
            }
        }
    }
    (
        StatusCode::UNAUTHORIZED,
        [
            (header::WWW_AUTHENTICATE, "Basic realm=\"KVBA\""),
            (header::CACHE_CONTROL, "no-store"),
        ],
    )
        .into_response()
}

pub(super) fn router(service: Arc<Briefings>) -> Router {
    Router::new()
        .route("/feeds/{id}", get(fetch))
        .with_state(service)
}
