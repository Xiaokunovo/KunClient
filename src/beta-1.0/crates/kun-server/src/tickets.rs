//! 下载票据（Node signDownloadTicket/verifyDownloadTicket/downloadAllowlist 的移植）。
//! 票据 = base64url(`exp_ms|uid|epoch|resource`) + '.' + base64url(HMAC_SHA256(域分离子密钥, payload))。
//! resource 为安装包文件名或 drivers/文件名；下载器不需要持有登录 JWT。
//! 域分离：DL_TICKET_KEY = HMAC_SHA256(JWT_SECRET, 'kunclient-download-ticket-v1')。

use crate::state::AppState;

pub const DL_TICKET_TTL_MS: i64 = 10 * 60 * 1000;

fn dl_ticket_key(state: &AppState) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(state.config.jwt_secret.as_bytes()).expect("hmac");
    mac.update(b"kunclient-download-ticket-v1");
    mac.finalize().into_bytes().to_vec()
}

fn b64url_encode(data: &[u8]) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, data)
}
fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, s.as_bytes()).ok()
}

fn now_ms() -> i64 {
    crate::util::now_ms()
}

pub(crate) fn sign_download_ticket(state: &AppState, auth: &crate::auth::RequireAuth, file: &str) -> String {
    let exp = (now_ms() + DL_TICKET_TTL_MS).min(auth.expires_at.saturating_mul(1000));
    let payload = format!("{}|{}|{}|{}", exp, auth.id(), auth.epoch, file);
    let mac = hmac_sha256_base64_url(&dl_ticket_key(state), &payload);
    format!("{}.{}", b64url_encode(payload.as_bytes()), mac)
}

fn hmac_sha256_base64_url(key: &[u8], msg: &str) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac");
    mac.update(msg.as_bytes());
    b64url_encode(&mac.finalize().into_bytes())
}

/// 校验票据；通过返回 { file, exp }，失败返回 None（不细分原因）
pub fn verify_download_ticket(state: &AppState, ticket: &str) -> Option<(String, i64)> {
    let dot = ticket.rfind('.')?;
    if dot == 0 {
        return None;
    }
    let payload_b64 = &ticket[..dot];
    let mac_b64 = &ticket[dot + 1..];
    let payload = String::from_utf8(b64url_decode(payload_b64)?).ok()?;
    let expect = hmac_sha256_base64_url(&dl_ticket_key(state), &payload);
    if !timing_safe_eq(mac_b64, &expect) {
        return None;
    }
    let mut fields = payload.splitn(4, '|');
    let exp: i64 = fields.next()?.parse().ok()?;
    let id: i64 = fields.next()?.parse().ok()?;
    let epoch: i64 = fields.next()?.parse().ok()?;
    let file = fields.next()?;
    if exp <= now_ms() || file.is_empty() {
        return None;
    }
    crate::auth::session_actor(state, id, epoch).ok()?;
    Some((file.to_owned(), exp))
}

fn timing_safe_eq(a: &str, b: &str) -> bool {
    crate::util::timing_safe_eq(a, b)
}

/// 允许下载的文件名白名单 —— 只认 app_settings.download_url 指向的 exe 与其同名 7z
pub fn download_allowlist(state: &AppState) -> Vec<String> {
    let dl = crate::db::get_setting(&state.db, "download_url", "");
    let last = dl.rsplit('/').next().unwrap_or("");
    let exe = percent_decode_component(last.split('?').next().unwrap_or(""));
    let mut out = Vec::new();
    if !exe.is_empty() {
        out.push(exe.clone());
    }
    if exe.to_lowercase().ends_with(".exe") {
        out.push(format!("{}.7z", &exe[..exe.len() - 4]));
    }
    out
}

fn percent_decode_component(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
