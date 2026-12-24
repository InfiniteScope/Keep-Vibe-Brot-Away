//! Separate read-only listener. No ingest routes, redirects or access log.
mod link;

use super::*;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing::get};
use base64::{Engine, engine::general_purpose::*};
use quick_xml::escape::escape;
use std::sync::Weak;
use subtle::ConstantTimeEq;

pub(super) use link::Origin;

pub(super) const ADDRESS: &str = "127.0.0.1:17864";
const KEEP: usize = 50;
const WEBSITE: &str = "https://github.com/InfiniteScope/Keep-Vibe-Brot-Away";

records! { derive(Copy, Default, PartialEq, Eq, Hash) pub(super) enum Kind { #[default] Basic, Link, Selected } }

impl Kind {
    queries! { basic(&self) -> bool = *self == Self::Basic; }

    fn digest(self, secret: &[u8]) -> [u8; 32] {
        match self {
            Self::Basic => *blake3::hash(secret).as_bytes(),
            Self::Link => blake3::derive_key("KVBA private RSS link v1", secret),
            Self::Selected => blake3::derive_key("KVBA selected RSS link v1", secret),
        }
    }
}

records! {resource pub(super) enum Issue { Basic, Link(Origin), Selected(Origin) } }

records! { output pub(super) struct Issued { pub id: String, pub password: Option<String>, pub link: Option<qr::Code> } }

records! { stored derive(Clone, PartialEq, Eq)
    pub(super) struct Credential {
        pub id: String, pub issued: Time,
        #[serde(default, skip_serializing_if = "Kind::basic")] pub kind: Kind, digest: [u8; 32],
    }
    pub(super) struct Feed {
        pub id: String, pub credentials: Vec<Credential>,
        // Publication receipts, not read receipts. Fetching never writes the book.
        pub published: Vec<Mark>,
    }
}

impl Feed {
    queries! {
        pub new() -> Self = Self { id: super::nonce(), credentials: vec![], published: vec![] };
        pub valid(&self) -> bool =
            hex(&self.id, 32) && (1..=16).contains(&self.credentials.len()) && self.credentials.iter().all(|c| hex(&c.id, 32))
                && self.credentials.iter().map(|c| &c.id).all_unique()
                && self.credentials.iter().map(|c| (c.kind, &c.digest)).all_unique();
    }

    pub fn issue(&mut self, now: Time, issue: Issue) -> Result<Issued> {
        reject_if!(self.credentials.len() >= 16, "订阅凭证已达上限，请先撤销不再使用的凭证。");
        let secret = URL_SAFE_NO_PAD.encode(crate::crypto::random::<32>()?);
        let (kind, origin) = match issue {
            Issue::Basic => (Kind::Basic, None),
            Issue::Link(o) => (Kind::Link, Some(o)),
            Issue::Selected(o) => (Kind::Selected, Some(o)),
        };
        let (digest, link) = (kind.digest(secret.as_bytes()), origin.map(|o| o.issue(&secret)).transpose()?);
        let (password, id) = (link.is_none().then_some(secret), super::nonce());
        self.credentials.push(Credential { id: id.clone(), issued: now, kind, digest });
        Ok(Issued { id, password, link })
    }

    queries! { credential(&self, kind: Kind, digest: &[u8; 32]) -> Option<&Credential> =
    self.credentials.iter().find(|c| c.kind == kind && bool::from(c.digest.ct_eq(digest))); }
}

pub(super) fn recent(items: &[BriefItem], learning: bool) -> Vec<&BriefItem> {
    // Select by first publication, retaining the catalogue's priority order.
    let latest = items.iter().filter(|i| !i.learning || learning).sorted_by_key(|i| Reverse(i.published_at));
    let ids = latest.take(KEEP).map(|i| &i.brief_id).collect::<HashSet<_>>();
    items.iter().filter(|i| ids.contains(&i.brief_id)).collect()
}

fn basic_digest(headers: &HeaderMap) -> Option<[u8; 32]> {
    let (scheme, value) = headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    return_if!(!scheme.eq_ignore_ascii_case("Basic") || value.len() > 128, None);
    Some(Kind::Basic.digest(STANDARD.decode(value).ok()?.strip_prefix(b"kvba:")?))
}

records! {value pub(super) struct Article { pub title: String, pub description: String, pub html: String } }

queries! { in Reading;
    pub description(&self) -> String = format!("{}\n\n下一步　{}\n依据　{}", self.summary, self.next_action, self.evidence_summary);
    pub html(&self) -> String = html(&escape(&self.summary), &self.next_action, &self.evidence_summary);
    pub feed(&self) -> Article = Article { title: self.title.clone(), description: self.description(), html: self.html() };
}

queries! { html(lead_html: &str, action: &str, basis: &str) -> String =
format!("<p>{lead_html}</p><p><strong>下一步</strong>　{}</p><p><strong>依据</strong>　{}</p>", escape(action), escape(basis)); }

fn article(item: &BriefItem) -> Article {
    let (r, check) = (item.feed_reading(), item.check_sentence());
    let correction = item.correction_of.as_ref().map(|id| format!("更正原条目 {id}。")).unwrap_or_default();
    let lead = if item.verification == Verification::Failed || item.correction_of.is_some() {
        format!("{check}下一步，{}{}", r.next_action, r.impact)
    } else {
        format!("{}{check}下一步，{}", r.impact, r.next_action)
    };
    let evidence = format!("{}{}。", r.summary, r.evidence_summary);
    let description = format!("{lead} {}依据为{}。{correction}", r.summary, r.evidence_summary);
    let mut html = html(&format!("<strong>{}</strong>{}", escape(check), escape(r.impact)), &r.next_action, &evidence);
    when!(!correction.is_empty() => html.push_str(&format!("<p>{}</p>", escape(&correction))));
    Article { title: r.title, description, html }
}

pub(super) fn sample(item: &BriefItem) -> String {
    let a = article(item);
    format!("{}\n{}", a.title, a.description)
}

pub(super) fn xml(alias: &str, items: &[&BriefItem]) -> String {
    let articles = items.iter().map(|i| {
        let category = if i.learning {
            "学习"
        } else if i.pending() {
            "待确认"
        } else {
            "项目动态"
        };
        (i.brief_id.as_str(), i.published_at, category, article(i))
    });
    render(alias, articles)
}

pub(super) fn render<'a>(alias: &str, items: impl Iterator<Item = (&'a str, Time, &'a str, Article)>) -> String {
    use std::fmt::Write;
    let title = escape(alias);
    let mut text = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <rss version=\"2.0\" xmlns:content=\"http://purl.org/rss/1.0/modules/content/\"><channel>\
        <title>{title} · 简报</title><link>{WEBSITE}</link>\
        <description>项目变化、检查结果与下一步建议</description><language>zh-CN</language>\n"
    );
    for (id, time, category, a) in items {
        // Some readers key new articles by link, ignoring guid. Use a stable
        // fragment on the public project page, never a credential or feed URL.
        let (id, date, category) = (escape(id), time.to_rfc2822(), escape(category));
        let (title, description, html) = (escape(a.title), escape(a.description), escape(a.html));
        writeln!(
            text,
            "<item><guid isPermaLink=\"false\">{id}</guid><link>{WEBSITE}#{id}</link>\
            <pubDate>{date}</pubDate><title>{title}</title><description>{description}</description>\
            <content:encoded>{html}</content:encoded><category>{category}</category></item>"
        )
        .unwrap();
    }
    text.push_str("</channel></rss>\n");
    text
}

fn serve(project: &Project, book: &Book, feed: &Feed, credential: &Credential, method: &Method, headers: &HeaderMap) -> Response {
    let alias = &book.preferences.alias;
    let body = if credential.kind == Kind::Selected {
        project.plan(book, Utc::now()).xml(alias)
    } else {
        xml(alias, &book.feed_items(feed).collect::<Vec<_>>())
    };
    let tag = format!("\"{}\"", blake3::hash(body.as_bytes()).to_hex());
    let weak_match = |s: &str| s == "*" || s.strip_prefix("W/").unwrap_or(s) == tag;
    let tags = headers.get_all(header::IF_NONE_MATCH).iter().filter_map(|v| v.to_str().ok());
    let cached = tags.flat_map(|v| v.split(',')).map(str::trim).any(weak_match);
    let policy = if credential.kind.basic() { "private, no-cache" } else { "private, no-store" };
    let common = [
        (header::CACHE_CONTROL, policy),
        (header::VARY, "Authorization"),
        (header::ETAG, tag.as_str()),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    when!(method == Method::GET => project.record_fetch(&credential.id, Utc::now()));
    return_if!(cached, (StatusCode::NOT_MODIFIED, common).into_response());
    (common, [(header::CONTENT_TYPE, "application/rss+xml; charset=utf-8")], body).into_response()
}

// The service owns the listener task. Routes and idle connections must not
// keep that service (and its data directory lease) alive in return.
type Service = State<Weak<Briefings>>;
fn respond(s: &Weak<Briefings>, method: &Method, headers: &HeaderMap, id: Option<&str>, keys: &[(Kind, [u8; 32])]) -> Option<Response> {
    s.upgrade()?.projects().into_iter().find_map(|p| {
        let b = p.view()?;
        let feed = b.rss.as_ref().filter(|f| id.is_none_or(|id| id == f.id))?;
        Some(serve(&p, &b, feed, keys.iter().find_map(|(kind, key)| feed.credential(*kind, key))?, method, headers))
    })
}

async fn fetch(State(s): Service, Path(id): Path<String>, method: Method, headers: HeaderMap) -> Response {
    basic_digest(&headers).and_then(|k| respond(&s, &method, &headers, Some(&id), &[(Kind::Basic, k)])).unwrap_or_else(|| {
        (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Basic realm=\"KVBA\""), (header::CACHE_CONTROL, "no-store")]).into_response()
    })
}

async fn private(State(s): Service, uri: Uri, method: Method, headers: HeaderMap) -> Response {
    let denied = || (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")]).into_response();
    // Exact, unescaped spelling only. Never put the requested path into errors.
    let token = uri.path().strip_prefix(link::PREFIX).unwrap_or_default();
    return_if!(uri.query().is_some() || token.len() != 43 || URL_SAFE_NO_PAD.decode(token).is_err(), denied());
    let digests = [Kind::Selected, Kind::Link].map(|kind| (kind, kind.digest(token.as_bytes())));
    respond(&s, &method, &headers, None, &digests).unwrap_or_else(denied)
}

queries! { pub(super) router(service: &Arc<Briefings>) -> Router =
Router::new().route("/feeds/{id}", get(fetch)).route("/feeds/private/{token}", get(private)).with_state(Arc::downgrade(service)); }
