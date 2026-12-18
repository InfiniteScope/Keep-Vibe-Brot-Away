//! A reader that only accepts a URL needs its own revocable credential.
//! Neither the URL nor its QR code belongs in Book, logs or feed contents.
use super::super::{Result, qr};
use super::ADDRESS;

pub(super) const PREFIX: &str = "/feeds/private/";
const INVALID_ORIGIN: &str = "请填写可信的 HTTPS 入口，例如 https://rss.example.com。不要包含账号、路径或参数。";

/// The origin only controls the QR code and copy target. Never connect to it,
/// derive it from the Host header or use it as a listener address.
pub(in crate::briefing) struct Origin(String);

impl Origin {
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.strip_suffix('/').unwrap_or(input);
        return_if!(input == format!("http://{ADDRESS}"), Ok(Self(input.to_owned())));
        let authority = input.strip_prefix("https://").ok_or(INVALID_ORIGIN)?;
        reject_if!(
            authority.is_empty()
                || authority.len() > 255
                || authority.ends_with(':')
                || !authority.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b':' | b'[' | b']')),
            INVALID_ORIGIN
        );
        let url = reqwest::Url::parse(input).map_err(|_| INVALID_ORIGIN)?;
        let host = url.host_str().ok_or(INVALID_ORIGIN)?;
        reject_if!(
            url.port() == Some(0)
                || host.split('.').any(|label| label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-')),
            INVALID_ORIGIN
        );
        // Do not silently reinterpret octal, decimal or shortened IPv4 names.
        let origin = url.origin().ascii_serialization();
        reject_if!(!input.eq_ignore_ascii_case(&origin) && !input.eq_ignore_ascii_case(&format!("{origin}:443")), INVALID_ORIGIN);
        Ok(Self(origin))
    }

    queries! { pub preview(&self) -> String = format!("{}{PREFIX}••••", self.0); }

    queries! { pub(super) issue(self, secret: &str) -> Result<qr::Code> = qr::encode(format!("{}{PREFIX}{secret}", self.0)); }
}
