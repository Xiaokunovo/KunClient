//! 客户端侧路由：握手 / 版本 / 额度 / 环境检测 / 日志上传 / 申诉 / 下载 / 套餐 / 固件目录。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use axum::extract::{FromRequestParts, Request, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::auth::{self, RequireAuth};
use crate::fileserve::send_binary_file;
use crate::middleware;
use crate::respond;
use crate::routes::*;
use crate::state::AppState;
use crate::util::*;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v2/client/handshake", get(handshake_get).post(handshake_post))
        .route("/api/v2/health", get(health))
        .route("/api/v2/site/info", get(site_info))
        .route("/api/v2/app/version", get(app_version))
        .route("/api/v2/app/update-manifest", get(app_update_manifest))
        // v1 兼容别名：控制台/旧客户端仍调用这些路径；中间件的 URI 重写无法改变 axum
        // 已完成的路由匹配，必须在路由表显式注册（带 Deprecation 头由中间件补）。
        .route("/api/app/version", get(app_version))
        .route("/api/app/update-manifest", get(app_update_manifest))
        .route("/api/site/info", get(site_info))
        .route("/api/v2/app/download/{file}", get(app_download))
        .route("/api/v2/app/limits", get(app_limits))
        .route("/api/v2/app/check", post(app_check))
        .route("/api/v2/app/consume", post(app_consume))
        .route("/api/v2/app/quota", get(app_quota))
        .route("/api/v2/client/env/challenge", post(env_challenge))
        .route("/api/v2/client/env/report", post(env_report))
        .route("/api/v2/client/env/challenge-anon", post(env_challenge_anon))
        .route("/api/v2/client/env/anonymous", post(env_anonymous))
        .route("/api/v2/client/logs", post(client_logs))
        // 刷机操作记录上报：客户端每次动作自动 POST 一条
        .route("/api/v2/client/flash-records", post(flash_records_report))
        // 用户自查：只返回自己的记录
        .route("/api/v2/client/flash-records", get(flash_records_mine))
        // 用户查看自己某条记录的完整操作日志
        .route("/api/v2/client/flash-records/{id}/log", get(flash_records_mine_log))
        .route("/api/v2/appeal", post(appeal))
        // 安装包 / 工具（binary 优先 + base64 兜底）
        .route("/api/v2/packages/tools/file", get(packages_tools_file))
        .route("/api/v2/packages/tools/meta", get(packages_tools_meta))
        .route("/api/v2/packages/tools", get(packages_tools))
        .route("/api/v2/tools/{filename}", get(tools_file))
        .route("/api/v2/packages/scrcpy", get(packages_scrcpy))
        .route("/api/v2/packages/scrcpy/meta", get(packages_scrcpy_meta))
        .route("/api/v2/packages/scrcpy/file", get(packages_scrcpy_file))
        .route("/api/v2/packages/drivers", get(packages_drivers))
        .route("/api/v2/packages/drivers/file/{filename}", get(packages_driver_file))
        .route("/api/v2/loaders/firehose/index", get(loaders_firehose_index))
        .route("/api/v2/loaders/firehose/file", get(loaders_firehose_file))
        .route("/api/v2/loaders/{loader_type}", get(loaders_type))
        .route("/api/v2/firmware/catalog", get(firmware_catalog))
}

// ─────────────────────────── 静态资源路径 ───────────────────────────

fn tools_zip(state: &AppState) -> PathBuf {
    state.config.assets_dir.join("tools.zip")
}
fn tools_dir(state: &AppState) -> PathBuf {
    state.config.assets_dir.join("tools")
}
fn scrcpy_zip(state: &AppState) -> PathBuf {
    state.config.assets_dir.join("scrcpy.zip")
}

// mtime 缓存 base64（Node cachedFileBase64 的移植）
static FILE_B64_CACHE: OnceLock<Mutex<std::collections::HashMap<PathBuf, (i64, String)>>> = OnceLock::new();

fn cached_file_base64(path: &PathBuf) -> Option<String> {
    let st = std::fs::metadata(path).ok()?;
    let mtime_ms = st
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)?;
    let cache = FILE_B64_CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Some((m, b64)) = cache.lock().unwrap().get(path) {
        if *m == mtime_ms {
            return Some(b64.clone());
        }
    }
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, std::fs::read(path).ok()?);
    cache.lock().unwrap().insert(path.clone(), (mtime_ms, b64.clone()));
    Some(b64)
}

// ─────────────────────────── handshake ───────────────────────────

async fn handshake_post(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    let (sid, secret, expires_in) = middleware::sig_issue_session(&state);
    let mut data = json!({
        "sid": sid,
        "secret": secret,
        "expiresIn": expires_in,
        "serverTime": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0),
    });
    if state.config.enc.mode != "off" {
        data["enc"] = json!({
            "alg": "A256GCM",
            "v": 1,
            "required": state.config.enc.mode == "enforce",
        });
    }
    respond::json_ok(json!({ "success": true, "data": data }))
}

async fn handshake_get(_req: Request) -> Response {
    respond::json_ok(json!({
        "success": true,
        "data": { "serverTime": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0) },
    }))
}

// ─────────────────────────── health / site/info ───────────────────────────

async fn health(_req: Request) -> Response {
    respond::json_ok(json!({ "status": "ok" }))
}

async fn site_info(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    // 2026-10-20：付费下线后对外口径固定为「免费」
    let internal = crate::db::get_setting(&state.db, "internal_stage", "0") == "1";
    let download_enabled = !internal && crate::db::get_setting(&state.db, "site_download_enabled", "1") != "0";
    respond::json_ok(json!({
        "success": true,
        "data": {
            "stage": "free",
            "freeNow": true,
            "paidMode": false,
            "vipRequired": false,
            "trialDays": 0,
            "priceNote": "",
            "version": crate::db::get_setting(&state.db, "version", "1.0.4"),
            "downloadEnabled": download_enabled,
        }
    }))
}

// ─────────────────────────── app/version ───────────────────────────

pub fn min_client_version(state: &AppState) -> String {
    crate::db::get_setting(&state.db, "min_client_version", "").trim().to_string()
}
fn is_internal_stage(state: &AppState) -> bool {
    crate::db::get_setting(&state.db, "internal_stage", "0") == "1"
}

async fn app_version(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    if !state.limiters.version.hit(&ip) {
        return respond::rate_limited(60);
    }
    let internal = is_internal_stage(&state);
    let update_open = middleware::is_cloud_update_open(&state);
    let dl_url_raw = crate::db::get_setting(&state.db, "download_url", "");
    let dl_url = if update_open {
        let d = dl_url_raw.trim();
        if d.is_empty() {
            format!("{}/assets/KunClient.exe", state.config.public_url.trim_end_matches('/'))
        } else {
            d.to_string()
        }
    } else {
        String::new()
    };
    // 仅「v2 签名且已登录」才签发下载票据
    let v2_signed = req.extensions().get::<middleware::V2Signed>().is_some();
    let verified_auth = req.extensions().get::<RequireAuth>();
    let verified = v2_signed && verified_auth.is_some();
    let allowlist = crate::tickets::download_allowlist(&state);
    let dl_file = allowlist.first().cloned().unwrap_or_default();
    let ticket = match verified_auth {
        Some(actor) if verified && !dl_file.is_empty() && update_open => {
            crate::tickets::sign_download_ticket(&state, actor, &dl_file)
        }
        _ => String::new(),
    };
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let client_version = client_version_of(Some(ua));
    let exe_re = regex::Regex::new(r"(?i)\.exe(\?|$)").unwrap();
    let zip_url = if update_open && exe_re.is_match(&dl_url) {
        exe_re.replace(&dl_url, ".7z$1").to_string()
    } else {
        String::new()
    };
    let size_text = if update_open { crate::mail::package_size_text(&state, &dl_url) } else { String::new() };
    let mut response = respond::json_ok(json!({
        "success": true,
        "data": {
            "version": crate::db::get_setting(&state.db, "version", "1.0.4"),
            "forceUpdate": crate::db::get_setting(&state.db, "force_update", "1") == "1",
            "minVersion": min_client_version(&state),
            "clientVersion": client_version,
            "buildDate": crate::db::get_setting(&state.db, "build_date", "2026-09-13"),
            "updateEnabled": update_open,
            "updateClosedReason": if update_open { "" } else if internal { "internal_stage" } else { "cloud_update_disabled" },
            "downloadUrl": dl_url,
            "zipUrl": zip_url,
            "sizeText": size_text,
            "changelog": crate::db::get_setting(&state.db, "changelog", ""),
            "toolExpire": crate::db::get_setting(&state.db, "tool_expire", ""),
            "verified": verified,
            "downloadTicket": ticket,
            "ticketExpiresIn": if ticket.is_empty() { 0 } else { crate::tickets::DL_TICKET_TTL_MS / 1000 },
            "ticketRequiresLogin": true,
            "updateManifestUrl": "/api/v2/app/update-manifest",
            "packageUrl": if !ticket.is_empty() && !dl_file.is_empty() {
                format!(
                    "/api/v2/app/download/{}?t={}",
                    crate::fileserve::percent_encode(&dl_file),
                    crate::fileserve::percent_encode(&ticket)
                )
            } else {
                String::new()
            },
        }
    }));
    // 响应里可能含账号绑定的下载票据，不能被中间缓存复用给其他用户。
    response.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}

// ─────────────────────────── app/update-manifest ───────────────────────────

/// 带缓存控制的 JSON 响应：签名清单绝不能被中间层缓存成旧版本。
fn no_store(mut resp: Response) -> Response {
    resp.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    resp
}

/// 下发离线签名清单（tools/sign-update.mjs 生成到 assets/update-manifest.json）。
/// 只透传 version/file/sha256/sig 四个字段，其它内容一律不外泄。
async fn app_update_manifest(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    if !state.limiters.version.hit(&ip) {
        return respond::rate_limited(60);
    }
    // 内测阶段 / 云端更新关闭：与 app_download 同一口径
    if !middleware::is_cloud_update_open(&state) {
        let internal = is_internal_stage(&state);
        return no_store(respond::json_status(
            StatusCode::FORBIDDEN,
            json!({
                "success": false,
                "code": if internal { "INTERNAL_STAGE" } else { "CLOUD_UPDATE_DISABLED" },
                "message": if internal {
                    "内测阶段暂不开放更新清单。"
                } else {
                    "云端更新已暂时关闭，暂不提供更新清单。"
                },
            }),
        ));
    }

    let path = state.config.assets_dir.join("update-manifest.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(_) => {
            return no_store(respond::json_status(
                StatusCode::NOT_FOUND,
                json!({ "success": false, "message": "更新清单不存在。" }),
            ));
        }
    };
    let doc: Value = match serde_json::from_str(&raw) {
        Ok(doc) => doc,
        Err(e) => {
            return no_store(respond::json_status(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "success": false, "message": format!("更新清单 JSON 解析失败：{}", e) }),
            ));
        }
    };
    // 兼容客户端 parse_manifest 的口径：顶层对象或 {"data": {...}} 包装都接受
    let data = doc.get("data").filter(|v| v.is_object()).unwrap_or(&doc);
    let version = data.get("version").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let file = data.get("file").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let sha256 = data.get("sha256").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
    let sig = data.get("sig").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let invalid = |msg: String| no_store(respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "message": msg })));
    if version.is_empty() || file.is_empty() {
        return invalid("更新清单缺少 version / file，或字段不是非空字符串。".to_string());
    }
    if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return invalid("更新清单 sha256 不是 64 位十六进制字符串。".to_string());
    }
    if sig.is_empty()
        || base64::Engine::decode(&base64::engine::general_purpose::STANDARD, sig.as_bytes())
            .map(|b| b.is_empty())
            .unwrap_or(true)
    {
        return invalid("更新清单 sig 缺失或不是合法的 base64 字符串。".to_string());
    }
    no_store(respond::json_ok(json!({
        "success": true,
        "data": { "version": version, "file": file, "sha256": sha256, "sig": sig },
    })))
}

// ─────────────────────────── app/download/:file ───────────────────────────

async fn app_download(State(state): State<Arc<AppState>>, req: Request) -> Response {
    // 内测阶段 / 云端更新关闭：带票下载同样一律拒绝
    if !middleware::is_cloud_update_open(&state) {
        let mut resp = respond::json_status(
            StatusCode::FORBIDDEN,
            json!({
                "success": false,
                "code": if is_internal_stage(&state) { "INTERNAL_STAGE" } else { "CLOUD_UPDATE_DISABLED" },
                "message": if is_internal_stage(&state) { "内测阶段暂不开放下载。" } else { "云端更新已暂时关闭，暂不提供自更新下载。" },
            }),
        );
        resp.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
        return resp;
    }
    let raw_file = req
        .uri()
        .path()
        .strip_prefix("/api/v2/app/download/")
        .unwrap_or("")
        .to_string();
    let want = percent_decode(&raw_file);
    // 文件名必须逐字命中白名单（防目录穿越）
    if !crate::tickets::download_allowlist(&state).contains(&want) {
        return respond::json_status(
            StatusCode::FORBIDDEN,
            json!({ "success": false, "code": "DL_FILE_NOT_ALLOWED", "message": "不允许下载该文件。" }),
        );
    }
    let ticket_param = req
        .uri()
        .query()
        .and_then(|q| q.split('&').find_map(|kv| {
            let mut it = kv.splitn(2, '=');
            (it.next() == Some("t")).then(|| it.next().unwrap_or("").to_string())
        }))
        .unwrap_or_default();
    let ticket = percent_decode(&ticket_param);
    match crate::tickets::verify_download_ticket(&state, &ticket) {
        Some((file, _exp)) if file == want => {
            let path = state.config.assets_dir.join(&want);
            if !path.exists() {
                return respond::err(StatusCode::NOT_FOUND, "安装包不存在。");
            }
            private_binary_file(req.headers(), &path, &want)
        }
        _ => respond::json_status(
            StatusCode::FORBIDDEN,
            json!({ "success": false, "code": "DL_TICKET_INVALID", "message": "下载票据无效或已过期，请重新检查更新后再下载。" }),
        ),
    }
}

fn percent_decode(s: &str) -> String {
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
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ─────────────────────────── app/limits / quota ───────────────────────────

async fn app_limits(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    // modules 与额度一起下发
    let mut limits = crate::catalog::get_member_limits();
    if let Some(obj) = limits.as_object_mut() {
        if let Some(mods) = crate::catalog::get_modules(&state).get("modules").cloned() {
            obj.insert("modules".to_string(), mods);
        }
    }
    respond::json_ok(json!({ "success": true, "data": limits }))
}

fn feature_key_valid(k: &str) -> bool {
    crate::catalog::FEATURE_CATALOG.iter().any(|f| f.0 == k)
}

async fn app_check(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let feature_key = body.get("featureKey").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if !feature_key_valid(&feature_key) {
        return respond::err(StatusCode::BAD_REQUEST, "未知功能项");
    }
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(user) = crate::catalog::load_quota_user(&state, auth.id()) else {
        return respond::err(StatusCode::UNAUTHORIZED, "账号不存在或已被删除");
    };
    respond::json_ok(json!({ "success": true, "data": crate::catalog::quota_decision(&state, &user, &feature_key, false) }))
}

async fn app_consume(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let feature_key = body.get("featureKey").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if !feature_key_valid(&feature_key) {
        return respond::err(StatusCode::BAD_REQUEST, "未知功能项");
    }
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(user) = crate::catalog::load_quota_user(&state, auth.id()) else {
        return respond::err(StatusCode::UNAUTHORIZED, "账号不存在或已被删除");
    };
    respond::json_ok(json!({ "success": true, "data": crate::catalog::quota_decision(&state, &user, &feature_key, true) }))
}

async fn app_quota(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(user) = crate::catalog::load_quota_user(&state, auth.id()) else {
        return respond::err(StatusCode::UNAUTHORIZED, "账号不存在或已被删除");
    };
    let day = crate::util::quota_day_key();
    let mut features = serde_json::Map::new();
    for (key, _, _) in crate::catalog::FEATURE_CATALOG {
        let q = crate::catalog::feature_quota_for(&user, key);
        let used = crate::catalog::usage_today(&state, auth.id(), key, &day);
        let cap = q["cap"].as_i64().unwrap_or(0);
        features.insert(
            key.to_string(),
            json!({
                "open": q["open"],
                "openByLevel": q["openByLevel"],
                "cap": cap,
                "used": used,
                "remaining": if cap > 0 { (cap - used).max(0) } else { -1 },
                "module": if q["module"].is_null() { Value::Null } else { crate::catalog::module_pub_info(&q["module"]) },
                "moduleOk": q["moduleOk"],
            }),
        );
    }
    let eff_level = crate::util::effective_vip_level(
        user.get("vip_level").and_then(|v| v.as_str()),
        user.get("vip_expire_at").and_then(|v| v.as_str()),
    );
    respond::json_ok(json!({
        "success": true,
        "data": { "day": day, "level": eff_level, "features": features },
    }))
}

// ─────────────────────────── 环境检测 ───────────────────────────

fn random_puzzle() -> (String, String) {
    use rand::RngCore;
    let mut rng = rand::thread_rng();
    let a = 2 + (rng.next_u32() % 998) as i64;
    let b = 2 + (rng.next_u32() % 998) as i64;
    let op_idx = rng.next_u32() % 3;
    let (op, r) = match op_idx {
        0 => ("+", a + b),
        1 => ("-", a - b),
        _ => ("*", a * b),
    };
    (format!("{} {} {}", a, op, b), format!("{}{}", r, puzzle_salt()))
}

fn env_challenge_answer_prune(state: &AppState) {
    let now = std::time::Instant::now();
    state
        .challenge_answers
        .lock()
        .unwrap()
        .retain(|_, (_, t)| now.duration_since(*t) < std::time::Duration::from_secs(3600));
}

async fn env_challenge(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    env_challenge_answer_prune(&state);
    let nonce = random_hex(24);
    // 一人只保留最新一枚；顺带清超过 30 分钟的陈货
    let _ = state.db.run("DELETE FROM env_challenges WHERE user_id = ?", vec![auth.id().into()]);
    let _ = state.db.run(
        "DELETE FROM env_challenges WHERE datetime(created_at) < datetime('now', '-30 minutes')",
        vec![],
    );
    let _ = state.db.run(
        "INSERT OR REPLACE INTO env_challenges (nonce, user_id, created_at) VALUES (?, ?, ?)",
        vec![nonce.clone().into(), auth.id().into(), now_iso().into()],
    );
    crate::db::save_db();
    let (puzzle, expected) = random_puzzle();
    state
        .challenge_answers
        .lock()
        .unwrap()
        .insert(nonce.clone(), (expected, std::time::Instant::now()));
    respond::json_ok(json!({ "success": true, "data": { "nonce": nonce, "puzzle": puzzle } }))
}

async fn env_report(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let nonce = body.get("nonce").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let payload = body.get("payload").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let sig = body.get("sig").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if nonce.is_empty() || payload.is_empty() || sig.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "缺少 nonce / payload / sig");
    }
    if payload.len() > 4000 {
        return respond::err(StatusCode::BAD_REQUEST, "上报内容过长");
    }
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let user = auth::load_actor_by_id(&state.db, auth.id());
    let Some(user) = user else {
        return respond::err(StatusCode::UNAUTHORIZED, "账号不存在");
    };
    let uid = auth.id();

    // nonce 一次性：不存在 / 不属于本人 = HIGH
    let cr = state
        .db
        .query_one("SELECT user_id FROM env_challenges WHERE nonce = ?", vec![nonce.clone().into()])
        .ok()
        .flatten();
    let nonce_ok = cr
        .as_ref()
        .and_then(|r| r.get("user_id").and_then(|v| v.as_i64()))
        .map(|id| id == uid)
        .unwrap_or(false);
    if !nonce_ok {
        let result = crate::envguard::evaluate_env_signal(&state, &user, "nonce_invalid", "上报凭据无效（重复或过期）", "", &ip);
        crate::db::save_db();
        return respond::json_ok(json!({ "success": true, "data": { "accepted": false, "results": [result] } }));
    }
    let _ = state.db.run("DELETE FROM env_challenges WHERE nonce = ?", vec![nonce.clone().into()]);

    let parsed: Option<Value> = serde_json::from_str(&payload).ok();
    let Some(parsed) = parsed.filter(|v| v.is_object()) else {
        return respond::err(StatusCode::BAD_REQUEST, "payload 不是合法 JSON");
    };
    let build = parsed.get("build").and_then(|v| v.as_str()).unwrap_or("").chars().take(40).collect::<String>();

    let mut results: Vec<Value> = Vec::new();

    // 防伪校验：答错 = 客户端不是原版；空答案不判（旧客户端不发 answer）
    let expected = state.challenge_answers.lock().unwrap().remove(&nonce).map(|(v, _)| v);
    let answer = body.get("answer").and_then(|v| v.as_str()).unwrap_or("");
    if let Some(exp) = &expected {
        if !answer.is_empty() && answer != exp {
            results.push(crate::envguard::evaluate_env_signal(
                &state,
                &user,
                "challenge_fail",
                "客户端校验未通过（版本不对或被修改）",
                &build,
                &ip,
            ));
        }
    }

    // 签名校验（HMAC-SHA256(key, nonce + '|' + payload)，64 位小写 hex）
    let want = crate::util::env_sign(&nonce, &payload);
    let got_sig = sig.to_lowercase();
    let sig_re = regex::Regex::new(r"^[0-9a-f]{64}$").unwrap();
    let sig_ok = sig_re.is_match(&got_sig) && got_sig == want;
    if !sig_ok {
        results.push(crate::envguard::evaluate_env_signal(
            &state,
            &user,
            "bad_hmac",
            "上报数据校验失败（疑似被篡改）",
            &build,
            &ip,
        ));
    } else {
        // 多开：60 秒内 ≥ 阈值 个不同实例标识
        let inst_id = parsed.get("instanceId").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if !inst_id.is_empty() {
            let now = std::time::Instant::now();
            let mut map = state.env_instances.lock().unwrap();
            let m = map.entry(uid).or_default();
            m.insert(inst_id, now);
            m.retain(|_, t| now.duration_since(*t) < std::time::Duration::from_secs(60));
            let need = crate::db::get_setting(&state.db, "env_multi_instance_threshold", "3")
                .trim()
                .parse::<usize>()
                .unwrap_or(3);
            let count = m.len();
            if count >= need {
                drop(map);
                results.push(crate::envguard::evaluate_env_signal(
                    &state,
                    &user,
                    "multi_instance",
                    &format!("60 秒内 {} 个实例", count),
                    &build,
                    &ip,
                ));
            }
        }
        // 客户端自述信号
        if let Some(list) = parsed.get("signals").and_then(|v| v.as_array()) {
            for s in list.iter().take(20) {
                let signal = s.get("signal").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if signal.is_empty() {
                    continue;
                }
                let detail = s.get("detail").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect::<String>();
                results.push(crate::envguard::evaluate_env_signal(&state, &user, &signal, &detail, &build, &ip));
            }
        }
    }
    crate::db::save_db();

    // 回执里带上当前封禁态
    let banned_hit = results.iter().find(|r| r.get("banned").and_then(|v| v.as_bool()) == Some(true)).cloned();
    let (banned, until) = match banned_hit {
        Some(r) => (true, r.get("until").cloned().unwrap_or(Value::Null)),
        None => match auth::load_actor_by_id(&state.db, uid).as_ref().map(auth::active_ban_of) {
            Some(Some(b)) => (true, b.until.map(Value::String).unwrap_or(Value::Null)),
            _ => (false, Value::Null),
        },
    };
    respond::json_ok(json!({
        "success": true,
        "data": {
            "accepted": true,
            "results": results,
            "banned": banned,
            "until": until,
        },
    }))
}

async fn env_challenge_anon(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let ip = if ip.is_empty() { "unknown".to_string() } else { ip };
    if !state.limiters.anon_env.hit(&ip) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "请求过于频繁，请稍后再试");
    }
    {
        let now = std::time::Instant::now();
        state
            .anon_challenges
            .lock()
            .unwrap()
            .retain(|_, o| now.duration_since(o.t) < std::time::Duration::from_secs(3600));
    }
    let nonce = random_hex(24);
    let (puzzle, expected) = random_puzzle();
    state.anon_challenges.lock().unwrap().insert(
        nonce.clone(),
        crate::state::AnonChallenge { ip, expected, t: std::time::Instant::now() },
    );
    respond::json_ok(json!({ "success": true, "data": { "nonce": nonce, "puzzle": puzzle } }))
}

async fn env_anonymous(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let ip = if ip.is_empty() { "unknown".to_string() } else { ip };
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let nonce = body.get("nonce").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let payload = body.get("payload").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let sig = body.get("sig").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if nonce.is_empty() || payload.is_empty() || sig.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "缺少 nonce / payload / sig");
    }
    if payload.len() > 4000 {
        return respond::err(StatusCode::BAD_REQUEST, "上报内容过长");
    }
    let exp = state.anon_challenges.lock().unwrap().remove(&nonce);
    let expected_ok = exp.as_ref().map(|e| e.ip == ip).unwrap_or(false);
    if exp.is_none() || !expected_ok {
        crate::envguard::record_env_report(&state, 0, "", "high", "nonce_invalid", "匿名上报：上报凭据无效（重复或过期）", "", &ip);
        crate::db::save_db();
        return respond::json_ok(json!({ "success": true, "data": { "accepted": false, "reason": "nonce_invalid" } }));
    }
    let parsed: Option<Value> = serde_json::from_str(&payload).ok();
    let Some(parsed) = parsed.filter(|v| v.is_object()) else {
        return respond::err(StatusCode::BAD_REQUEST, "payload 不是合法 JSON");
    };
    let build = parsed.get("build").and_then(|v| v.as_str()).unwrap_or("").chars().take(40).collect::<String>();
    let mut results: Vec<Value> = Vec::new();
    let answer = body.get("answer").and_then(|v| v.as_str()).unwrap_or("");
    // 防伪校验：答错判 challenge_fail；空答案不判（老客户端不发这个字段）
    if !answer.is_empty() && answer != exp.as_ref().map(|e| e.expected.as_str()).unwrap_or("") {
        results.push(crate::envguard::evaluate_anon_env_signal(
            &state,
            &ip,
            "challenge_fail",
            "匿名上报：客户端校验未通过（版本不对或被修改）",
            &build,
        ));
    }
    let want = crate::util::env_sign(&nonce, &payload);
    let got_sig = sig.to_lowercase();
    let sig_re = regex::Regex::new(r"^[0-9a-f]{64}$").unwrap();
    let sig_ok = sig_re.is_match(&got_sig) && got_sig == want;
    if !sig_ok {
        results.push(crate::envguard::evaluate_anon_env_signal(
            &state,
            &ip,
            "bad_hmac",
            "匿名上报：数据校验失败（疑似被篡改）",
            &build,
        ));
    } else if let Some(list) = parsed.get("signals").and_then(|v| v.as_array()) {
        for s in list.iter().take(20) {
            let signal = s.get("signal").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if signal.is_empty() {
                continue;
            }
            let detail = s.get("detail").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect::<String>();
            results.push(crate::envguard::evaluate_anon_env_signal(&state, &ip, &signal, &detail, &build));
        }
    }
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "data": { "accepted": true, "results": results } }))
}

// ─────────────────────────── client/logs ───────────────────────────

async fn client_logs(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let raw_len = raw.len();
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let build = body.get("build").and_then(|v| v.as_str()).unwrap_or("").chars().take(40).collect::<String>();
    let note = body.get("note").and_then(|v| v.as_str()).unwrap_or("").chars().take(500).collect::<String>();
    let files = body.get("files").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    if files.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "没有要上传的日志文件");
    }
    if files.len() > 5 {
        return respond::err(StatusCode::BAD_REQUEST, "一次最多上传 5 个日志文件");
    }
    // 防刷：同账号 1 小时 5 份
    let recent_count = state.db.count(
        "SELECT COUNT(*) FROM client_logs WHERE user_id = ? AND datetime(created_at) > datetime('now', '-1 hour')",
        vec![auth.id().into()],
    );
    if recent_count >= 5 {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "上传太频繁，请稍后再试（每小时最多 5 份）");
    }
    // 先校验再落盘：名字只允许 字母数字._-，base64 逐个解
    let name_re = regex::Regex::new(r"^[\w.-]{1,64}$").unwrap();
    let mut total: usize = 0;
    for f in &files {
        let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("").chars().take(64).collect::<String>();
        if !name_re.is_match(&name) {
            return respond::err(StatusCode::BAD_REQUEST, "日志文件名不合法");
        }
        let content = f.get("content").and_then(|v| v.as_str()).unwrap_or("");
        let buf = match base64::Engine::decode(&base64::engine::general_purpose::STANDARD, content.as_bytes()) {
            Ok(b) => b,
            Err(_) => return respond::err(StatusCode::BAD_REQUEST, "日志内容不是合法 base64"),
        };
        if buf.is_empty() {
            continue; // 空文件跳过
        }
        if buf.len() > 4 * 1024 * 1024 {
            return respond::err(StatusCode::BAD_REQUEST, "单个日志文件不能超过 4MB");
        }
        total += buf.len();
        if total > 8 * 1024 * 1024 {
            return respond::err(StatusCode::BAD_REQUEST, "日志总大小不能超过 8MB");
        }
    }
    if raw_len == 0 {
        return respond::err(StatusCode::BAD_REQUEST, "上传内容为空");
    }
    if let Err(e) = std::fs::create_dir_all(&state.config.client_log_dir) {
        eprintln!("[ClientLogs] 创建目录失败: {}", e);
        return respond::err(StatusCode::INTERNAL_SERVER_ERROR, format!("保存日志失败：{}", e));
    }
    // 先插行拿自增 id，再用 id 命名文件（同锁取回 id，避免并发串号覆盖别人日志）。
    let log_id = state
        .db
        .run_and_rowid(
            "INSERT INTO client_logs (user_id, username, build, note, size, file, ip, status) VALUES (?, ?, ?, ?, 0, '', ?, 'new')",
            vec![auth.id().into(), auth.username().into(), build.clone().into(), note.into(), ip.into()],
        )
        .unwrap_or(0);
    if log_id <= 0 {
        return respond::err(StatusCode::INTERNAL_SERVER_ERROR, "保存日志失败：无法分配日志编号");
    }
    let file_name = format!("client-log-{}.json", log_id);
    let file_path = state.config.client_log_dir.join(&file_name);
    match std::fs::write(&file_path, &raw) {
        Ok(_) => {
            let size = raw_len as i64;
            let _ = state.db.run(
                "UPDATE client_logs SET file = ?, size = ? WHERE id = ?",
                vec![file_name.into(), size.into(), log_id.into()],
            );
            crate::db::save_db();
            eprintln!("[ClientLogs] #{} 收到 {} 的日志（{} B，build {}）", log_id, auth.username(), size, build);
            respond::json_ok(json!({ "success": true, "message": "日志已上传，谢谢！", "data": { "id": log_id, "size": size } }))
        }
        Err(e) => respond::err(StatusCode::INTERNAL_SERVER_ERROR, format!("保存日志失败：{}", e)),
    }
}

// ──────────────────── 刷机操作记录（自动上报 + 自查） ────────────────────

/// 客户端上报一次刷机操作。
///
/// 设计取舍：
///   · **不校验也不拒绝**异常字段，只做长度截断 —— 上报日志不该因为
///     某个字段超长就让用户的操作流程报错；
///   · 限流按账号做（每分钟 120 条），正常刷机一次最多产生几十条事件，
///     不会误伤；异常客户端也不会把库写爆；
///   · 未登录也允许（只读操作时用户可能还没登录），此时 user_id 为空。
async fn flash_records_report(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);

    // 🔴 硬闸门：刷机记录**只支持 Rust 客户端**上报（2026-12-12 用户要求）。
    //    缺 clientKind 或值不是 'rust' 一律拒收 —— 不依赖客户端自觉，
    //    将来若有人给 C++ 客户端补上报点，不会静默混进 Rust 的记录里。
    //    与 Node 服务端（server.js 的 flashRecordsReport）同一套契约。
    let client_kind = body
        .get("clientKind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if client_kind != "rust" {
        return respond::err(
            StatusCode::BAD_REQUEST,
            "刷机记录目前只支持 Rust 客户端上报".to_string(),
        );
    }

    // 鉴权可选：带了 token 就记账号，没带就记匿名。
    let (user_id, username) = {
        let (mut parts, _) = req.into_parts();
        match RequireAuth::from_request_parts(&mut parts, &state).await {
            Ok(a) => (Some(a.id()), a.username().to_string()),
            Err(_) => (None, String::new()),
        }
    };

    let take = |key: &str, max: usize| -> String {
        body.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(max)
            .collect()
    };

    // 限流：同账号（或同 IP）每分钟最多 120 条，防刷库。
    let recent = if let Some(uid) = user_id {
        state.db.count(
            "SELECT COUNT(*) FROM flash_records WHERE user_id = ? AND datetime(created_at) > datetime('now', '-1 minute')",
            vec![uid.into()],
        )
    } else {
        state.db.count(
            "SELECT COUNT(*) FROM flash_records WHERE ip = ? AND datetime(created_at) > datetime('now', '-1 minute')",
            vec![ip.clone().into()],
        )
    };
    if recent >= 120 {
        // 返回 200 但不再入库：客户端不该因为限流而中断刷机流程。
        return respond::json_ok(json!({ "success": true, "data": { "stored": false } }));
    }

    let operation = take("operation", 120);
    let device = take("device", 120);
    let package = take("package", 400);
    let partitions = take("partitions", 2000);
    let message = take("message", 2000);
    let app_version = take("appVersion", 40);
    // 整个操作日志（最多 2000 行，客户端会带上），上限给足避免截断。
    let log = take("log", 1_500_000);
    let success = body.get("success").and_then(|v| v.as_bool()).unwrap_or(false);
    let duration_ms = body.get("durationMs").and_then(|v| v.as_i64()).unwrap_or(0);
    let client_time_ms = body.get("timeMs").and_then(|v| v.as_i64()).unwrap_or(0);

    // 同锁内插入并取回 id（分两次加锁在并发下会串号）。
    let id = state
        .db
        .run_and_rowid(
            "INSERT INTO flash_records \
             (user_id, username, operation, device, package, partitions, success, message, duration_ms, client_time_ms, ip, app_version, log) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                user_id.into(),
                username.into(),
                operation.into(),
                device.into(),
                package.into(),
                partitions.into(),
                (success as i64).into(),
                message.into(),
                duration_ms.into(),
                client_time_ms.into(),
                ip.into(),
                app_version.into(),
                log.into(),
            ],
        )
        .unwrap_or(0);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "data": { "id": id, "stored": true } }))
}

/// 用户查自己的刷机记录（后台/客户端「刷机记录」页用）。
///
/// 只返回**当前登录账号**的记录，靠 user_id 过滤，不接受任何「查别人」的参数。
async fn flash_records_mine(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let query = parts.uri.query().unwrap_or("");
    let limit = local_query_param(query, "limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let offset = local_query_param(query, "offset")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    let rows = state
        .db
        .query_all(
            "SELECT id, operation, device, package, partitions, success, message, \
                    duration_ms, client_time_ms, app_version, \
                    CASE WHEN length(COALESCE(log, '')) > 0 THEN 1 ELSE 0 END AS has_log, created_at \
             FROM flash_records WHERE user_id = ? ORDER BY id DESC LIMIT ? OFFSET ?",
            vec![auth.id().into(), limit.into(), offset.into()],
        )
        .unwrap_or_default();
    let total = state.db.count(
        "SELECT COUNT(*) FROM flash_records WHERE user_id = ?",
        vec![auth.id().into()],
    );
    respond::json_ok(json!({
        "success": true,
        "data": { "items": rows, "total": total, "limit": limit, "offset": offset }
    }))
}

/// 用户查看自己某条刷机记录的完整操作日志（只能查自己的记录）。
async fn flash_records_mine_log(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = parts
        .uri
        .path()
        .rsplit('/')
        .nth(1)
        .and_then(|s| s.parse::<i64>().ok())
    else {
        return respond::err(StatusCode::BAD_REQUEST, "无效的记录编号");
    };
    let row = state
        .db
        .query_one(
            "SELECT id, log FROM flash_records WHERE id = ? AND user_id = ?",
            vec![id.into(), auth.id().into()],
        )
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::err(StatusCode::NOT_FOUND, "记录不存在或无权查看");
    };
    let log = row.get("log").and_then(|v| v.as_str()).unwrap_or("").to_string();
    respond::json_ok(json!({ "success": true, "data": { "id": id, "log": log } }))
}

/// 取查询串里的某个参数（本模块自用，避免和 admin_api 的同名函数耦合）。
fn local_query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then_some(v)
    })
}

// ─────────────────────────── appeal ───────────────────────────

async fn appeal(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let ip = if ip.is_empty() { "unknown".to_string() } else { ip };
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let contact = body.get("contact").and_then(|v| v.as_str()).unwrap_or("").trim().chars().take(100).collect::<String>();

    if username.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请填写账号名");
    }
    if content.chars().count() < 10 {
        return respond::err(StatusCode::BAD_REQUEST, "请说明具体情况（至少 10 个字）");
    }
    if content.chars().count() > 1000 {
        return respond::err(StatusCode::BAD_REQUEST, "申诉内容最多 1000 字");
    }
    // 同 IP 限流（内存，1 小时 5 条）
    {
        let now = std::time::Instant::now();
        let mut map = state.appeal_ip_hits.lock().unwrap();
        let hits = map.entry(ip.clone()).or_default();
        hits.retain(|t| now.duration_since(*t) < std::time::Duration::from_secs(3600));
        if hits.len() >= 5 {
            return respond::err(StatusCode::TOO_MANY_REQUESTS, "提交过于频繁，请稍后再试");
        }
        hits.push(now);
    }
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE username = ?", vec![username.clone().into()])
        .ok()
        .flatten();
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "账号不存在");
    };
    let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let Some(ban) = auth::active_ban_of(&user) else {
        return respond::err(StatusCode::BAD_REQUEST, "该账号当前未被封禁，无需申诉");
    };
    // 绝不自动解封：只送到管理员面前
    let pend = state.db.query_one(
        "SELECT id FROM appeals WHERE user_id = ? AND status = 'pending' LIMIT 1",
        vec![uid.into()],
    ).ok().flatten();
    if pend.is_some() {
        return respond::json_status(StatusCode::CONFLICT, json!({ "success": false, "message": "已有一条待处理的申诉，请等待处理结果" }));
    }
    let recent = state.db.query_one(
        "SELECT id FROM appeals WHERE user_id = ? AND created_at > datetime('now', '-7 days') LIMIT 1",
        vec![uid.into()],
    ).ok().flatten();
    if recent.is_some() {
        return respond::json_status(StatusCode::CONFLICT, json!({ "success": false, "message": "7 天内已提交过申诉，不能重复提交" }));
    }
    let _ = state.db.run(
        "INSERT INTO appeals (user_id, username, ban_reason, content, contact, ip) VALUES (?,?,?,?,?,?)",
        vec![uid.into(), username.clone().into(), ban.reason.chars().take(200).collect::<String>().into(), content.into(), contact.into(), ip.into()],
    );
    crate::db::save_db();
    eprintln!("[Appeal] 账号 #{} {} 提交申诉（封禁原因：{}）", uid, username, ban.reason);
    let state2 = Arc::clone(&state);
    let user2 = user.clone();
    tokio::spawn(async move {
        let _ = crate::mail::send_account_mail(
            &state2,
            "appeal_ack",
            Some(&user2),
            &crate::mail::AccountMailInfo::default(),
        )
        .await;
    });
    respond::json_ok(json!({ "success": true, "message": "申诉已提交，我们会人工复核，请留意登录页的处理结果" }))
}

// ─────────────────────────── packages / tools / loaders / firmware ───────────────────────────

/// 资源包元数据：客户端下载前先拿 SHA-256 / 大小，下载后校验，失败即删除。
async fn packages_meta(_state: &AppState, path: &PathBuf, file_name: &str) -> Response {
    let Ok(bytes) = std::fs::read(path) else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "message": "资源包不存在" }));
    };
    let size = bytes.len() as u64;
    respond::json_ok(json!({
        "success": true,
        "data": {
            "schema": 1,
            "file": file_name,
            "size": size,
            "sha256": crate::util::sha256_hex(&bytes),
        }
    }))
}

async fn packages_tools_meta(State(state): State<Arc<AppState>>) -> Response {
    packages_meta(&state, &tools_zip(&state), "tools.zip").await
}

async fn packages_scrcpy_meta(State(state): State<Arc<AppState>>) -> Response {
    packages_meta(&state, &scrcpy_zip(&state), "scrcpy.zip").await
}

async fn packages_tools_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let path = tools_zip(&state);
    if !path.exists() {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "message": "Tools package not found" }));
    }
    send_binary_file(req.headers(), &path, "tools.zip")
}

async fn packages_tools(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    let path = tools_zip(&state);
    if !path.exists() {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "message": "Tools package not found" }));
    }
    match cached_file_base64(&path) {
        Some(b64) => respond::json_ok(json!({ "success": true, "data": b64, "size": (b64.len() * 3) / 4 })),
        None => respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "message": "Tools package not found" })),
    }
}

async fn tools_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let filename = req.uri().path().strip_prefix("/api/v2/tools/").unwrap_or("").to_string();
    let allowed = ["adb.exe", "fastboot.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll"];
    if !allowed.contains(&filename.as_str()) {
        return respond::json_status(StatusCode::FORBIDDEN, json!({ "success": false, "message": "Forbidden" }));
    }
    let path = tools_dir(&state).join(&filename);
    if !path.exists() {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "message": "Not found" }));
    }
    send_binary_file(req.headers(), &path, &filename)
}

async fn packages_scrcpy(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    let path = scrcpy_zip(&state);
    if !path.exists() {
        return respond::json_ok(json!({ "success": true, "data": "", "message": "scrcpy not available on server", "size": 0 }));
    }
    match cached_file_base64(&path) {
        Some(b64) => respond::json_ok(json!({ "success": true, "data": b64, "size": (b64.len() * 3) / 4 })),
        None => respond::json_ok(json!({ "success": true, "data": "", "message": "scrcpy not available on server", "size": 0 })),
    }
}

async fn packages_scrcpy_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let path = scrcpy_zip(&state);
    if !path.exists() {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "message": "scrcpy not found" }));
    }
    send_binary_file(req.headers(), &path, "scrcpy.zip")
}

const DRIVER_EXT: [&str; 5] = [".zip", ".7z", ".exe", ".msi", ".inf"];

async fn packages_drivers(State(state): State<Arc<AppState>>, auth: RequireAuth, _req: Request) -> Response {
    let dir = state.config.assets_dir.join("drivers");
    let mut items: Vec<Value> = Vec::new();
    if dir.exists() {
        match std::fs::read_dir(&dir) {
            Ok(rd) => {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let ext = std::path::Path::new(&name)
                        .extension()
                        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
                        .unwrap_or_default();
                    if !DRIVER_EXT.contains(&ext.as_str()) {
                        continue;
                    }
                    let st = match entry.metadata() {
                        Ok(m) => m,
                        Err(_) => continue,
                    };
                    if !st.is_file() {
                        continue;
                    }
                    let updated_at = st
                        .modified()
                        .ok()
                        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                        .unwrap_or_default();
                    let resource = format!("drivers/{name}");
                    let ticket = crate::tickets::sign_download_ticket(&state, &auth, &resource);
                    items.push(json!({
                        "name": name,
                        "size": st.len(),
                        "updatedAt": updated_at,
                        "url": format!(
                            "/api/v2/packages/drivers/file/{}?t={}",
                            crate::fileserve::percent_encode(&name),
                            crate::fileserve::percent_encode(&ticket)
                        ),
                    }));
                }
                items.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
            }
            Err(e) => {
                return respond::json_ok(json!({ "success": false, "message": format!("读取驱动目录失败：{}", e), "data": [] }));
            }
        }
    }
    respond::json_ok(json!({ "success": true, "data": items, "count": items.len() }))
}

/// 私有二进制下载：与普通静态文件不同，禁止浏览器/共享代理缓存带票据的授权响应。
fn private_binary_file(headers: &axum::http::HeaderMap, path: &std::path::Path, name: &str) -> Response {
    let mut resp = send_binary_file(headers, path, name);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, "private, no-store".parse().unwrap());
    resp
}

/// 驱动下载器不持有 Bearer；只接受绑定当前账号会话、资源名和短有效期的下载票据。
async fn packages_driver_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let filename = percent_decode(
        req.uri()
            .path()
            .strip_prefix("/api/v2/packages/drivers/file/")
            .unwrap_or(""),
    );
    let ticket = req
        .uri()
        .query()
        .and_then(|q| q.split('&').find_map(|kv| {
            let (key, value) = kv.split_once('=')?;
            (key == "t").then(|| percent_decode(value))
        }))
        .unwrap_or_default();
    let invalid = || {
        respond::json_status(
            StatusCode::FORBIDDEN,
            json!({
                "success": false,
                "code": "DRIVER_TICKET_INVALID",
                "message": "驱动下载票据无效或已过期，请重新刷新驱动列表。",
            }),
        )
    };
    if filename.is_empty()
        || filename.contains(['/', '\\'])
        || filename.contains(':')
        || filename == "."
        || filename == ".."
        || ticket.is_empty()
    {
        return invalid();
    }
    let resource = format!("drivers/{filename}");
    let Some((signed_resource, _)) = crate::tickets::verify_download_ticket(&state, &ticket) else {
        return invalid();
    };
    if signed_resource != resource {
        return invalid();
    }
    let path = state.config.assets_dir.join("drivers").join(&filename);
    if !path.is_file() {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "message": "驱动文件不存在。" }));
    }
    private_binary_file(req.headers(), &path, &filename)
}

// EDL 云端引导库：合规下线（只回「已下线」说明）
const FIREHOSE_OFFLINE_NOTE: &str =
    "云端引导库已按合规要求下线：请从你手机对应版本的官方固件包中提取 loader（本工具的固件解析可直接识别），不要使用来源不明的引导文件。";

async fn loaders_type(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let loader_type = req
        .uri()
        .path()
        .strip_prefix("/api/v2/loaders/")
        .unwrap_or("")
        .to_string();
    if !["firehose", "sahara"].contains(&loader_type.as_str()) {
        return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "message": "Invalid loader type" }));
    }
    let path = state.config.assets_dir.join("loaders").join(format!("{}_loader.mbn", loader_type));
    if !path.exists() {
        return respond::json_ok(json!({
            "success": true,
            "data": "",
            "message": format!("No {} loader available, please select local file", loader_type),
            "size": 0,
        }));
    }
    match std::fs::read(&path) {
        Ok(data) => respond::json_ok(json!({ "success": true, "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &data), "size": data.len() })),
        Err(_) => respond::json_ok(json!({
            "success": true,
            "data": "",
            "message": format!("No {} loader available, please select local file", loader_type),
            "size": 0,
        })),
    }
}

async fn loaders_firehose_index(_req: Request) -> Response {
    respond::json_ok(json!({ "success": true, "data": [], "count": 0, "message": FIREHOSE_OFFLINE_NOTE }))
}

async fn loaders_firehose_file(_req: Request) -> Response {
    respond::json_status(StatusCode::GONE, json!({ "success": false, "message": FIREHOSE_OFFLINE_NOTE }))
}

const FIRMWARE_CATALOG_FALLBACK: [(&str, &str, &str, &str); 10] = [
    ("OPPO", "OPPO 官网 · 中国大陆", "https://www.oppo.com/cn/", "官网「服务支持」或官方客服：可获取对应机型的官方固件 / 线刷包及刷机指引"),
    ("一加", "一加官网 · 中国", "https://www.oneplus.cn/", "官网服务支持页面可获取对应机型刷机包；也可联系一加官方客服"),
    ("realme", "realme 官网 · 中国", "https://www.realme.com/cn/", "官网服务支持可获取对应机型官方固件；也可联系 realme 官方客服"),
    ("小米", "小米 ROM 下载（官方）", "https://new.c.mi.com/rom/list", "官方 fastboot ROM（线刷包）列表，按机型选择对应版本；EDL 刷机用线刷包即可"),
    ("小米", "小米官网 · 服务支持", "https://www.mi.com/", "官网「服务支持」可获取官方固件与小米线刷工具的官方指引"),
    ("vivo", "vivo 官网 · 中国", "https://www.vivo.com/", "官网服务支持可获取对应机型官方固件 / 刷机包"),
    ("iQOO", "iQOO 官网 · 中国", "https://www.iqoo.com/", "官网服务支持可获取对应机型官方固件 / 刷机包"),
    ("荣耀", "荣耀官网 · 中国", "https://www.honor.cn/", "官网支持页可获取对应机型官方固件与服务指引"),
    ("华为", "华为消费者支持", "https://www.huawei.com/cn/support", "官方升级支持；部分机型的完整线刷包需走官方售后渠道获取"),
    ("三星", "三星官网 · 中国", "https://www.samsung.com/cn/", "官方支持与 Smart Switch；完整固件以官方渠道为准"),
];

fn firmware_fallback() -> Vec<Value> {
    FIRMWARE_CATALOG_FALLBACK
        .iter()
        .map(|(brand, name, url, note)| json!({ "brand": brand, "name": name, "url": url, "note": note }))
        .collect()
}

fn sanitize_firmware_entry(item: &Value) -> Option<Value> {
    let brand = item.get("brand")?.as_str()?.trim().to_string();
    let name = item.get("name")?.as_str()?.trim().to_string();
    let url = item.get("url")?.as_str()?.trim().to_string();
    let note = item.get("note").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if brand.is_empty() || name.is_empty() || url.is_empty() {
        return None;
    }
    if brand.chars().count() > 40 || name.chars().count() > 80 || note.chars().count() > 300 {
        return None;
    }
    if !url.to_lowercase().starts_with("https://") {
        return None;
    }
    let parsed = url::Url::parse(&url).ok()?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return None;
    }
    Some(json!({ "brand": brand, "name": name, "url": url, "note": note }))
}

async fn firmware_catalog(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    let file = state.config.assets_dir.join("firmware").join("catalog.json");
    let mut updated_at = "2026-11-17".to_string();
    let entries: Vec<Value> = match std::fs::read_to_string(&file) {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(doc) => {
                let mut list = if doc.is_array() {
                    doc.as_array().cloned().unwrap_or_default()
                } else {
                    doc.get("entries").and_then(|v| v.as_array()).cloned().unwrap_or_else(firmware_fallback)
                };
                if let Some(ts) = doc.get("updatedAt").and_then(|v| v.as_str()) {
                    updated_at = ts.to_string();
                }
                // 纵深防御：清洗一遍
                list = list.into_iter().filter(|v| sanitize_firmware_entry(v).is_some()).collect();
                list
            }
            Err(_) => {
                eprintln!("[firmware-catalog] 读取 assets/firmware/catalog.json 失败，回退内置清单");
                firmware_fallback()
            }
        },
        Err(_) => firmware_fallback(),
    };
    let mut seen = std::collections::HashSet::new();
    let mut clean: Vec<Value> = Vec::new();
    for raw in &entries {
        let Some(item) = sanitize_firmware_entry(raw) else { continue };
        let url = item["url"].as_str().unwrap_or("").to_string();
        if !seen.insert(url) {
            continue;
        }
        clean.push(item);
        if clean.len() >= 100 {
            break;
        }
    }
    respond::json_ok(json!({
        "success": true,
        "version": 1,
        "updatedAt": updated_at,
        "count": clean.len(),
        "data": clean,
    }))
}
