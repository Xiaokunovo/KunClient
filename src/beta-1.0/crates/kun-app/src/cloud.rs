//! 云端引导目录 —— 移植自 `kc/cloud/FirmwareCatalog.cpp`。
//!
//! 只收 https 官方入口链接；单条不合规静默丢弃，不拖累整份清单；
//! 按 url 去重（先到先得），最多 100 条。内置清单与服务端
//! `assets/firmware/catalog.json` 保持一致，离线兜底用。

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareCatalogEntry {
    pub brand: String,
    pub name: String,
    pub url: String,
    pub note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedCatalog {
    pub entries: Vec<FirmwareCatalogEntry>,
    pub updated_at: String,
}

fn trimmed(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn trimmed_in(map: &serde_json::Map<String, Value>, key: &str) -> String {
    map.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn valid_https_url(raw: &str) -> bool {
    match url::Url::parse(raw) {
        Ok(u) => u.scheme() == "https" && u.host_str().is_some(),
        Err(_) => false,
    }
}

fn parse_entry(v: &Value) -> Option<FirmwareCatalogEntry> {
    let obj = v.as_object()?;
    let brand = trimmed(v, "brand");
    let name = trimmed(v, "name");
    let url = trimmed(v, "url");
    let note = trimmed(v, "note");
    if brand.is_empty() || name.is_empty() || url.is_empty() {
        return None;
    }
    // C++ 口径：brand<=40 / name<=80 / note<=300（按字符数）。
    if brand.chars().count() > 40 || name.chars().count() > 80 || note.chars().count() > 300 {
        return None;
    }
    if !valid_https_url(&url) {
        return None;
    }
    let _ = obj;
    Some(FirmwareCatalogEntry { brand, name, url, note })
}

/// 兼容 `{success:true,updatedAt,data:[...]}` 与裸数组 `[...]`。
pub fn parse_firmware_catalog(json: &[u8]) -> Result<ParsedCatalog, String> {
    let doc: Value = serde_json::from_slice(json).map_err(|e| format!("清单 JSON 解析失败: {}", e))?;
    let (items, updated_at) = if let Some(arr) = doc.as_array() {
        (arr, String::new())
    } else if doc.is_object() {
        let arr = doc
            .get("data")
            .or_else(|| doc.get("entries"))
            .and_then(Value::as_array)
            .ok_or_else(|| "清单 entries 不是数组".to_string())?;
        (arr, trimmed(&doc, "updatedAt"))
    } else {
        return Err("清单顶层既不是对象也不是数组".to_string());
    };

    let mut out = ParsedCatalog { updated_at, entries: Vec::new() };
    let mut seen = std::collections::HashSet::new();
    for item in items {
        if out.entries.len() >= 100 {
            break;
        }
        if let Some(entry) = parse_entry(item) {
            if seen.insert(entry.url.clone()) {
                out.entries.push(entry);
            }
        }
    }
    Ok(out)
}

/// 把服务端 `{success:true,updatedAt,data:[...]}` 或
/// `{success:true,data:{entries|data:[...],updatedAt}}` 归一成
/// `parse_firmware_catalog` 可直接吃的字节；裸数组原样返回。
pub fn normalize_catalog_response(json_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let doc: Value = serde_json::from_slice(json_bytes)
        .map_err(|e| format!("固件目录 JSON 解析失败：{}", e))?;
    if doc.is_array() {
        return Ok(json_bytes.to_vec());
    }
    let obj = doc.as_object().ok_or_else(|| "固件目录顶层既不是对象也不是数组".to_string())?;
    if obj.get("success").and_then(Value::as_bool) == Some(false) {
        return Err("服务端返回失败".to_string());
    }
    let (items, updated_at) = match obj.get("data").or_else(|| obj.get("entries")) {
        Some(Value::Array(arr)) => (arr.clone(), trimmed_in(obj, "updatedAt")),
        Some(Value::Object(inner)) => {
            let arr = inner
                .get("entries")
                .or_else(|| inner.get("data"))
                .and_then(Value::as_array)
                .ok_or_else(|| "固件目录 entries 不是数组".to_string())?
                .clone();
            let nested = trimmed_in(inner, "updatedAt");
            (arr, if nested.is_empty() { trimmed_in(obj, "updatedAt") } else { nested })
        }
        _ => return Err("固件目录 entries 不是数组".to_string()),
    };
    serde_json::to_vec(&json!({ "updatedAt": updated_at, "data": items }))
        .map_err(|e| format!("固件目录重新序列化失败：{}", e))
}

/// 拉取服务端目录；HTTP 非 2xx / 解析失败都返回 Err（由调用方决定是否兜底）。
pub fn fetch_firmware_catalog(base_url: &str) -> Result<ParsedCatalog, String> {
    let base = base_url.trim();
    if base.is_empty() {
        return Err("服务器地址为空".to_string());
    }
    // 服务端可能处于 enc enforce 模式：裸 GET 会拿到 426。复用 ApiClient
    // 先握手，再走签名/信封，与 UI 的 api_request 完全同一口径。
    let mut api = crate::net::ApiClient::new(base);
    api.ensure_session().map_err(|e| format!("拉取固件目录失败：{e}"))?;
    let response = api.get("/api/v2/firmware/catalog");
    if !response.ok {
        let why = if response.error.is_empty() {
            format!("HTTP {}", response.status)
        } else {
            response.error.clone()
        };
        return Err(format!("拉取固件目录失败：{why}"));
    }
    let normalized = normalize_catalog_response(&response.body)?;
    parse_firmware_catalog(&normalized)
}

/// 优先服务端目录；拉取或解析失败时回退内置清单（离线可用）。
pub fn load_or_builtin(base_url: &str) -> ParsedCatalog {
    fetch_firmware_catalog(base_url).unwrap_or_else(|_| builtin_firmware_catalog())
}

pub fn builtin_firmware_catalog() -> ParsedCatalog {
    let entries = [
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
    ParsedCatalog {
        entries: entries
            .iter()
            .map(|(brand, name, url, note)| FirmwareCatalogEntry {
                brand: (*brand).to_string(),
                name: (*name).to_string(),
                url: (*url).to_string(),
                note: (*note).to_string(),
            })
            .collect(),
        updated_at: "2026-11-17".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_server_shape_and_skip_bad_entries() {
        let doc = serde_json::json!({
            "success": true,
            "updatedAt": "2026-11-20",
            "data": [
                { "brand": "OPPO", "name": "官方", "url": "https://www.oppo.com/cn/", "note": "x" },
                { "brand": "BAD", "name": "http", "url": "http://example.com", "note": "" },
                { "brand": "BAD2", "name": "empty", "url": "https://", "note": "" },
                { "brand": "OPPO", "name": "重复", "url": "https://www.oppo.com/cn/", "note": "x" }
            ]
        });
        let parsed = parse_firmware_catalog(doc.to_string().as_bytes()).unwrap();
        assert_eq!(parsed.updated_at, "2026-11-20");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].brand, "OPPO");
    }

    #[test]
    fn parse_bare_array_and_builtin() {
        let arr = serde_json::json!([
            { "brand": "X", "name": "Y", "url": "https://example.com/a" }
        ]);
        assert_eq!(parse_firmware_catalog(arr.to_string().as_bytes()).unwrap().entries.len(), 1);
        let builtin = builtin_firmware_catalog();
        assert_eq!(builtin.entries.len(), 10);
        assert!(builtin.entries.iter().all(|e| e.url.starts_with("https://")));
        let bad = serde_json::json!({ "success": true });
        assert!(parse_firmware_catalog(bad.to_string().as_bytes()).is_err());
    }

    #[test]
    fn normalize_server_response_shapes() {
        let nested = serde_json::json!({
            "success": true,
            "data": {
                "entries": [
                    { "brand": "OPPO", "name": "官方", "url": "https://www.oppo.com/cn/" }
                ],
                "updatedAt": "2026-11-28"
            }
        });
        let bytes = normalize_catalog_response(nested.to_string().as_bytes()).unwrap();
        let parsed = parse_firmware_catalog(&bytes).unwrap();
        assert_eq!(parsed.updated_at, "2026-11-28");
        assert_eq!(parsed.entries.len(), 1);

        let flat = serde_json::json!({
            "success": true,
            "updatedAt": "2026-11-29",
            "count": 1,
            "data": [
                { "brand": "一加", "name": "官方", "url": "https://www.oneplus.cn/" }
            ]
        });
        let bytes = normalize_catalog_response(flat.to_string().as_bytes()).unwrap();
        assert_eq!(parse_firmware_catalog(&bytes).unwrap().updated_at, "2026-11-29");

        let failed = serde_json::json!({ "success": false, "message": "no" });
        assert!(normalize_catalog_response(failed.to_string().as_bytes()).is_err());
        assert!(normalize_catalog_response(b"broken").is_err());
    }
}
