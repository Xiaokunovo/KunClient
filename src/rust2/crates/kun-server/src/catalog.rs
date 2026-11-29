//! 功能目录 / 会员额度 / 增值模块（2026-09-28 起全开放不限次）。
//! FEATURE_CATALOG 与 MODULE_CATALOG 与 server.js 逐字一致（2026-10-13 digest：无 edl.oneclick，
//! 含 xiaomi.flash / mtk.flash / mtk.read / cmd.shell / driver.cloud）。

use std::sync::Arc;

use serde_json::{json, Value};

use crate::db::get_setting;
use crate::state::AppState;
use crate::util::{effective_vip_level, vip_level_label};

pub const FEATURE_CATALOG: &[(&str, &str, &str)] = &[
    ("edl.write", "写入指定分区", "刷写与擦除"),
    ("edl.erase", "擦除 / 格式化分区", "刷写与擦除"),
    ("edl.gpt", "分区表（GPT）写入 / 修复", "刷写与擦除"),
    ("fastboot.flash", "Fastboot 刷写", "刷写与擦除"),
    ("fastboot.erase", "Fastboot 擦除 / 格式化", "刷写与擦除"),
    ("fastboot.bl", "引导锁解锁 / 回锁", "刷写与擦除"),
    ("oneplus.flash", "OnePlus 一键刷写", "刷写与擦除"),
    ("xiaomi.flash", "小米线刷（Fastboot）", "刷写与擦除"),
    ("mtk.flash", "MTK 刷写（BROM / scatter）", "刷写与擦除"),
    ("edl.readtable", "读取分区表", "读取与备份"),
    ("edl.backup", "分区备份 / 导出镜像", "读取与备份"),
    ("payload.extract", "Payload 分区提取", "读取与备份"),
    ("mtk.read", "MTK 分区读回", "读取与备份"),
    ("android.tools", "Android 工具（OFP / OPS / Super 处理）", "专项与工具"),
    ("mirror.scrcpy", "屏幕镜像", "专项与工具"),
    ("app.manage", "应用管理（卸载 / 冻结 / 提包）", "专项与工具"),
    ("file.transfer", "文件传输与批量安装", "专项与工具"),
    ("cmd.shell", "命令行（ADB / Fastboot 指令台）", "专项与工具"),
    ("driver.cloud", "云端驱动下载", "专项与工具"),
];

pub const ALL_LEVELS: [&str; 3] = ["normal", "vip", "svip"];

/// 模块目录：features 为**代码默认归属**（get_modules 可读生效配置覆盖）
pub const MODULE_CATALOG: &[ModuleDef] = &[
    ModuleDef {
        id: "m1",
        name: "模块1",
        title: "刷写与擦除",
        desc: "EDL / Fastboot / MTK 刷写、擦除、GPT 与引导锁操作",
        features: &[
            "edl.write", "edl.erase", "edl.gpt", "fastboot.flash", "fastboot.erase", "fastboot.bl",
            "oneplus.flash", "xiaomi.flash", "mtk.flash",
        ],
    },
    ModuleDef {
        id: "m2",
        name: "模块2",
        title: "读取与备份",
        desc: "读取分区表、分区备份 / 导出镜像、Payload 分区提取、MTK 分区读回",
        features: &["edl.readtable", "edl.backup", "payload.extract", "mtk.read"],
    },
    ModuleDef {
        id: "m3",
        name: "模块3",
        title: "专项与工具",
        desc: "Android 工具（OFP / OPS / Super）、屏幕镜像、应用管理、文件传输、命令行、云端驱动",
        features: &["android.tools", "mirror.scrcpy", "app.manage", "file.transfer", "cmd.shell", "driver.cloud"],
    },
];

pub struct ModuleDef {
    pub id: &'static str,
    pub name: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub features: &'static [&'static str],
}

/// 生效的会员额度（2026-09-28 起全部「全开放 + 不限次」）
pub fn get_member_limits() -> Value {
    let mut levels = serde_json::Map::new();
    for lv in ALL_LEVELS {
        let mut limits = serde_json::Map::new();
        for f in FEATURE_CATALOG {
            limits.insert(f.0.to_string(), json!(0)); // 0 = 不限次
        }
        levels.insert(lv.to_string(), json!({ "open": ["*"], "limits": limits }));
    }
    let features: Vec<Value> = FEATURE_CATALOG
        .iter()
        .map(|(key, label, group)| json!({ "key": key, "label": label, "group": group }))
        .collect();
    let labels = json!({
        "normal": vip_level_label("normal"),
        "vip": vip_level_label("vip"),
        "svip": vip_level_label("svip"),
    });
    json!({
        "features": features,
        "levelLabels": labels,
        "levels": levels,
        "quotaEnabled": false,
    })
}

/// 读出生效的模块配置（控制台可迁移功能归属；缺省回落代码默认值）
pub fn get_modules(state: &Arc<AppState>) -> Value {
    let raw = get_setting(&state.db, "member_modules", "").trim().to_string();
    let mut parsed: Option<Value> = None;
    if !raw.is_empty() {
        match serde_json::from_str::<Value>(&raw) {
            Ok(v) => parsed = Some(v),
            Err(_) => warn_module_once(state, "[模块] member_modules 不是合法 JSON，已回落默认值"),
        }
    }
    let src = parsed
        .as_ref()
        .and_then(|p| p.get("modules"))
        .filter(|m| m.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));

    let valid_keys: std::collections::HashSet<&str> = FEATURE_CATALOG.iter().map(|f| f.0).collect();
    let mut claimed: std::collections::HashMap<String, &str> = std::collections::HashMap::new();

    // 第一遍：显式配置占位
    let mut explicit: std::collections::HashMap<&str, Vec<String>> = std::collections::HashMap::new();
    for def in MODULE_CATALOG {
        let cur = src.get(def.id).filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
        let Some(features) = cur.get("features").and_then(|v| v.as_array()) else { continue };
        let mut list: Vec<String> = Vec::new();
        for v in features {
            let key = v.as_str().unwrap_or("").trim().to_string();
            if !valid_keys.contains(key.as_str()) {
                warn_module_once(state, &format!("[模块] {} 的功能 {} 不在功能目录里，已忽略", def.id, key));
                continue;
            }
            if let Some(owner) = claimed.get(&key) {
                warn_module_once(state, &format!("[模块] 功能 {} 同时配在 {} 与 {}，已保留前者", key, owner, def.id));
                continue;
            }
            claimed.insert(key.clone(), def.id);
            if !list.contains(&key) {
                list.push(key);
            }
        }
        explicit.insert(def.id, list);
    }

    let modules: Vec<Value> = MODULE_CATALOG
        .iter()
        .map(|def| {
            let cur = src.get(def.id).filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
            let pick = |k: &str, fb: &str| {
                cur.get(k)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(fb)
                    .to_string()
            };
            // 模块不再按等级售卖：三个等级都视为已包含
            let features = if let Some(list) = explicit.get(def.id) {
                list.clone()
            } else {
                let mut f = Vec::new();
                for k in def.features {
                    if claimed.contains_key(*k) {
                        continue;
                    }
                    claimed.insert(k.to_string(), def.id);
                    f.push(k.to_string());
                }
                f
            };
            json!({
                "id": def.id,
                "name": pick("name", def.name),
                "title": pick("title", def.title),
                "desc": pick("desc", def.desc),
                "priceNote": pick("priceNote", ""),
                "features": features,
                "includedLevels": ALL_LEVELS,
            })
        })
        .collect();
    json!({ "modules": modules })
}

fn warn_module_once(state: &Arc<AppState>, msg: &str) {
    let mut set = state.module_warned.lock().unwrap();
    if set.insert(msg.to_string()) {
        eprintln!("{}", msg);
    }
}

/// 一致性自检：启动期报警（不是运行期才炸）
pub fn assert_feature_module_coverage() {
    let mut owner: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for m in MODULE_CATALOG {
        for k in m.features {
            if let Some(prev) = owner.get(k) {
                eprintln!("[模块] 功能 {} 同时属于 {} 与 {}", k, prev, m.id);
            }
            owner.insert(k, m.id);
        }
    }
    let orphan: Vec<&str> = FEATURE_CATALOG.iter().map(|f| f.0).filter(|k| !owner.contains_key(k)).collect();
    let ghost: Vec<&&str> = owner.keys().filter(|k| !FEATURE_CATALOG.iter().any(|f| f.0 == **k)).collect();
    if !orphan.is_empty() {
        eprintln!("[模块] 以下功能未归入任何模块（不受模块授权限制）: {}", orphan.join(", "));
    }
    if !ghost.is_empty() {
        eprintln!("[模块] 以下模块内 key 不在功能目录里（拼写错误？）: {}", ghost.iter().map(|s| **s).collect::<Vec<_>>().join(", "));
    }
}

/// 对外披露的模块信息
pub fn module_pub_info(m: &Value) -> Value {
    json!({
        "id": m.get("id"),
        "name": m.get("name"),
        "title": m.get("title"),
        "priceNote": m.get("priceNote").and_then(|v| v.as_str()).unwrap_or(""),
    })
}

/// 功能属于哪个模块（按生效配置推导）；未归入 → None
pub fn module_of_feature(state: &Arc<AppState>, feature_key: &str) -> Option<Value> {
    let mods = get_modules(state);
    mods.get("modules")?
        .as_array()?
        .iter()
        .find(|m| {
            m.get("features")
                .and_then(|f| f.as_array())
                .map(|arr| arr.iter().any(|k| k.as_str() == Some(feature_key)))
                .unwrap_or(false)
        })
        .cloned()
}

/// 某用户对某功能：是否开放 + 每日次数（2026-10-20 起恒开放 + 不限次）
pub fn feature_quota_for(_user: &Value, _feature_key: &str) -> Value {
    json!({
        "level": "normal",
        "open": true,
        "openByLevel": true,
        "cap": 0,
        "module": Value::Null,
        "moduleOk": true,
    })
}

pub fn usage_today(state: &Arc<AppState>, user_id: i64, feature_key: &str, day: &str) -> i64 {
    state
        .db
        .query_one(
            "SELECT count FROM feature_usage WHERE user_id = ? AND feature_key = ? AND day = ?",
            vec![user_id.into(), feature_key.into(), day.into()],
        )
        .ok()
        .flatten()
        .and_then(|r| r.get("count").and_then(|v| v.as_i64()))
        .unwrap_or(0)
}

pub fn usage_add(state: &Arc<AppState>, user_id: i64, feature_key: &str, day: &str, delta: i64) {
    let _ = state.db.run(
        "INSERT OR IGNORE INTO feature_usage (user_id, feature_key, day, count) VALUES (?, ?, ?, 0)",
        vec![user_id.into(), feature_key.into(), day.into()],
    );
    let _ = state.db.run(
        "UPDATE feature_usage SET count = count + ? WHERE user_id = ? AND feature_key = ? AND day = ?",
        vec![delta.into(), user_id.into(), feature_key.into(), day.into()],
    );
}

/// 额度裁决；consume=true 时在允许的前提下原子扣一次。
/// 返回 remaining：-1 表示不限次。
pub fn quota_decision(state: &Arc<AppState>, user: &Value, feature_key: &str, consume: bool) -> Value {
    let q = feature_quota_for(user, feature_key);
    let open = q["open"].as_bool().unwrap_or(false);
    if !open {
        let open_by_level = q["openByLevel"].as_bool().unwrap_or(true);
        let module_ok = q["moduleOk"].as_bool().unwrap_or(true);
        let reason = if open_by_level && !module_ok { "module" } else { "locked" };
        return json!({
            "allowed": false,
            "reason": reason,
            "feature": feature_key,
            "level": q["level"],
            "cap": 0,
            "used": 0,
            "remaining": 0,
            "module": if q["module"].is_null() { Value::Null } else { module_pub_info(&q["module"]) },
        });
    }
    let day = crate::util::quota_day_key();
    let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut used = usage_today(state, uid, feature_key, &day);
    let cap = 0i64; // 不限次
    if cap > 0 && used >= cap {
        return json!({
            "allowed": false, "reason": "exhausted", "feature": feature_key,
            "level": q["level"], "cap": cap, "used": used, "remaining": 0,
        });
    }
    if consume {
        if cap > 0 {
            usage_add(state, uid, feature_key, &day, 1);
            crate::db::save_db();
            used += 1;
        } else {
            used = 0; // 不限次不落库
        }
    }
    json!({
        "allowed": true,
        "reason": "",
        "feature": feature_key,
        "level": q["level"],
        "cap": cap,
        "used": used,
        "remaining": if cap > 0 { (cap - used).max(0) } else { -1 },
        "day": day,
    })
}

/// 加载裁决需要的会员字段
pub fn load_quota_user(state: &Arc<AppState>, user_id: i64) -> Option<Value> {
    state
        .db
        .query_one(
            "SELECT id, username, status, vip_level, vip_expire_at FROM users WHERE id = ?",
            vec![user_id.into()],
        )
        .ok()
        .flatten()
}

/// VIP 剩余天数（小于 1 天按 0 计）
pub fn vip_days_of(user: &Value) -> i64 {
    crate::util::days_left_of(user.get("vip_expire_at").and_then(|v| v.as_str()))
}

/// 计算授权信息 → 委托订阅内核
pub fn entitlement_of(state: &AppState, user: &Value) -> Value {
    crate::subscription::entitlement_of(state, user)
}

/// 环境检测：添加会员天数（负数为扣减）—— 实际实现委托 subscription::activate 不需要，
/// 这里保留 add_vip_days 供 key-login 等旧路径使用（直接写 vip_expire_at）。
pub fn add_vip_days(state: &Arc<AppState>, user_id: i64, days: i64) -> Option<String> {
    if days == 0 {
        return None;
    }
    let u = state
        .db
        .query_one("SELECT vip_expire_at FROM users WHERE id = ?", vec![user_id.into()])
        .ok()
        .flatten()?;
    let now = chrono::Utc::now();
    let mut base = now;
    if let Some(cur_raw) = u.get("vip_expire_at").and_then(|v| v.as_str()) {
        if let Some(cur) = crate::util::to_date(cur_raw) {
            if cur > now {
                base = cur;
            }
        }
    }
    let next = base + chrono::Duration::milliseconds(days * crate::util::DAY_MS);
    let iso = crate::util::safe_expire_iso(next)?;
    let _ = state.db.run("UPDATE users SET vip_expire_at = ? WHERE id = ?", vec![iso.clone().into(), user_id.into()]);
    Some(iso)
}

/// 新用户试用天数（vip_trial_days 设置，默认 0 = 不赠送）
pub fn apply_trial_days(state: &Arc<AppState>, user: &Value) {
    let days = get_setting(&state.db, "vip_trial_days", "0").trim().parse::<i64>().unwrap_or(0);
    if days <= 0 {
        return;
    }
    let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    if let Some(iso) = add_vip_days(state, uid, days) {
        let uname = user.get("username").and_then(|v| v.as_str()).unwrap_or("");
        eprintln!("[注册] 已为新用户 {} 赠送 {} 天会员试用（到期 {}）", uname, days, iso.chars().take(10).collect::<String>());
    }
}

/// 付费模式（2026-10-20 下线，恒 false）
pub fn is_paid_mode() -> bool {
    false
}
