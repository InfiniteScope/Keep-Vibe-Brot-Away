//! A one-time display in the settings window. Return only path coordinates,
//! never HTML markup, an external image URL or a file containing a credential.
use std::fmt::Write;

use super::*;
use qrcodegen::{QrCode, QrCodeEcc};

records! { output pub(super) struct Code { pub text: String, path: String, size: i32 } }

pub(super) fn encode(text: String) -> Result<Code> {
    let qr = QrCode::encode_text(&text, QrCodeEcc::Medium).map_err(|_| "无法生成二维码，请检查入口长度。")?;
    let mut path = String::new();
    for (y, x) in (0..qr.size()).cartesian_product(0..qr.size()).filter(|&(y, x)| qr.get_module(x, y)) {
        write!(path, "M{x} {y}h1v1h-1z").unwrap();
    }
    Ok(Code { text, path, size: qr.size() })
}
