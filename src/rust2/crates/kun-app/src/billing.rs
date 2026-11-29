//! Entitlement —— 订阅权益快照（移植自 `kc/billing/Entitlement.cpp`）。
//!
//! 纯逻辑，无网络、无 UI、无全局状态。口径（与 docs/subscription-system.md §3、
//! 服务端 entitlementOf() 逐字对应）：
//!   · 放行只看 licensed + subscription 状态 + periodEnd（+72h 离线宽限，严格小于）；
//!   · 旧 vipExpireAt/vipLevel 只补展示字段，绝不参与放行；
//!   · 时钟回拨 > 5min → activeAt() 保守失败（要求联网刷新）；effectiveNowMs 不回退；
//!   · isStaff（管理员/开发者）免订阅，仍可被 licensed=false 全局拒绝。
//!
//! 时间解析支持：ISO 8601（含毫秒）、SQLite datetime('now') 的 "yyyy-MM-dd HH:mm:ss"（UTC）、
//! 只有日期 "yyyy-MM-dd"（UTC，当天 23:59:59）、数值/纯数字字符串（<1e12 按秒，否则毫秒）。

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};

pub const OFFLINE_GRACE_MS: i64 = 72 * 3600 * 1000;
pub const CLOCK_ROLLBACK_TOLERANCE_MS: i64 = 5 * 60 * 1000;
const DAY_MS: i64 = 24 * 3600 * 1000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entitlement {
    pub licensed: bool,
    pub reason: String,
    /// none | trialing | active | expired
    pub status: String,
    pub plan_code: String,
    pub plan_name: String,
    pub period_start_ms: i64,
    pub period_end_ms: i64,
    pub days_left: i64,
    pub source: String,
    pub auto_renew: bool,
    pub trial_enabled: bool,
    pub trial_days: i64,
    pub trial_eligible: bool,
    pub trial_used: bool,
    pub is_staff: bool,
    pub enforced: bool,
    /// 服务端下发的 serverTime（0 = 未知）
    pub server_now_ms: i64,
    pub fetched_at_ms: i64,
    pub last_seen_local_ms: i64,
}

impl Entitlement {
    pub fn from_json(entitlement: &serde_json::Value, fetched_at_local_ms: i64) -> Self {
        let obj = entitlement.as_object().cloned().unwrap_or_default();
        let get = |key: &str| obj.get(key).cloned().unwrap_or(serde_json::Value::Null);
        let str_of = |key: &str| match get(key) {
            serde_json::Value::String(s) => s,
            _ => String::new(),
        };
        let bool_of = |key: &str, def: bool| match get(key) {
            serde_json::Value::Bool(b) => b,
            _ => def,
        };

        let mut e = Entitlement::default();
        e.fetched_at_ms = fetched_at_local_ms.max(0);
        e.last_seen_local_ms = e.fetched_at_ms;

        // 顶层裁决字段；licensed 缺失**按 false**
        e.licensed = bool_of("licensed", false);
        e.reason = str_of("reason");
        e.is_staff = bool_of("isStaff", false);
        e.enforced = bool_of("enforced", true);
        e.server_now_ms = time_value(&get("serverTime"));

        // 旧字段（展示专用）：legacy 子对象优先，顶层其次
        let legacy = get("legacy").as_object().cloned().unwrap_or_default();
        let legacy_str = |key: &str| legacy.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let legacy_num = |key: &str| legacy.get(key).map(number_of).unwrap_or(0);
        let legacy_level = {
            let in_legacy = legacy_str("vipLevel");
            if in_legacy.is_empty() { str_of("vipLevel") } else { in_legacy }
        };
        let legacy_expire = legacy_num("vipExpireAt").max(time_value(&get("vipExpireAt")));
        let mut legacy_days_left = legacy_num("vipDaysLeft");
        if legacy_days_left <= 0 {
            legacy_days_left = number_of(&get("vipDaysLeft"));
        }

        // subscription 块
        match get("subscription") {
            serde_json::Value::Object(sub) => {
                let sub_str = |key: &str| sub.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
                let sub_bool = |key: &str, def: bool| sub.get(key).and_then(|v| v.as_bool()).unwrap_or(def);
                e.status = normalized_status(&sub_str("status"));
                e.plan_code = sub_str("planCode");
                e.plan_name = sub_str("planName");
                e.period_start_ms = time_value(sub.get("periodStart").unwrap_or(&serde_json::Value::Null));
                e.period_end_ms = time_value(sub.get("periodEnd").unwrap_or(&serde_json::Value::Null));
                e.days_left = days_left_from(
                    e.period_end_ms,
                    e.server_now_ms,
                    e.fetched_at_ms,
                    number_of(sub.get("daysLeft").unwrap_or(&serde_json::Value::Null)),
                );
                e.source = sub_str("source");
                e.auto_renew = sub_bool("autoRenew", false);
            }
            _ => {
                e.status = "none".to_string();
                e.period_end_ms = legacy_expire;
                e.plan_name = legacy_level_label(&legacy_level);
                e.days_left = if legacy_days_left > 0 {
                    legacy_days_left
                } else {
                    days_left_from(legacy_expire, e.server_now_ms, e.fetched_at_ms, 0)
                };
                if legacy_expire > 0 {
                    e.source = "legacy".to_string();
                }
            }
        }

        // trial 块
        let trial = get("trial").as_object().cloned().unwrap_or_default();
        let trial_bool = |key: &str, def: bool| trial.get(key).and_then(|v| v.as_bool()).unwrap_or(def);
        let trial_num = |key: &str| number_of(trial.get(key).unwrap_or(&serde_json::Value::Null));
        e.trial_enabled = trial_bool("enabled", false);
        e.trial_days = trial_num("days");
        e.trial_eligible = trial_bool("eligible", false);
        e.trial_used = trial_bool("used", false);

        e
    }

    /// 本地 `subscription.dat` 缓存 → 快照（缺字段一律保守，不猜不放宽）。
    pub fn from_cache_json(object: &serde_json::Value) -> Self {
        let str_of = |key: &str| object.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let bool_of = |key: &str, def: bool| object.get(key).and_then(|v| v.as_bool()).unwrap_or(def);
        let num_of = |key: &str| number_of(object.get(key).unwrap_or(&serde_json::Value::Null));
        let num_time = |key: &str| time_value(object.get(key).unwrap_or(&serde_json::Value::Null));

        let mut e = Entitlement::default();
        e.licensed = bool_of("licensed", false);
        e.reason = str_of("reason");
        e.is_staff = bool_of("isStaff", false);
        e.enforced = bool_of("enforced", true);
        e.status = normalized_status(&str_of("status"));
        e.plan_code = str_of("planCode");
        e.plan_name = str_of("planName");
        e.period_start_ms = num_time("periodStartMs");
        e.period_end_ms = num_time("periodEndMs");
        e.days_left = num_of("daysLeft");
        e.source = str_of("source");
        e.auto_renew = bool_of("autoRenew", false);
        e.trial_enabled = bool_of("trialEnabled", false);
        e.trial_days = num_of("trialDays");
        e.trial_eligible = bool_of("trialEligible", false);
        e.trial_used = bool_of("trialUsed", false);
        e.server_now_ms = num_time("serverNowMs");
        e.fetched_at_ms = num_time("fetchedAtMs");
        e.last_seen_local_ms = num_time("lastSeenLocalMs");
        if e.last_seen_local_ms < e.fetched_at_ms {
            e.last_seen_local_ms = e.fetched_at_ms;
        }
        e
    }

    /// 序列化为本地缓存（不含 token/密码/任何凭据）。
    pub fn to_cache_json(&self) -> serde_json::Value {
        serde_json::json!({
            "v": 1,
            "licensed": self.licensed,
            "reason": self.reason,
            "isStaff": self.is_staff,
            "enforced": self.enforced,
            "status": self.status,
            "planCode": self.plan_code,
            "planName": self.plan_name,
            "periodStartMs": self.period_start_ms,
            "periodEndMs": self.period_end_ms,
            "daysLeft": self.days_left,
            "source": self.source,
            "autoRenew": self.auto_renew,
            "trialEnabled": self.trial_enabled,
            "trialDays": self.trial_days,
            "trialEligible": self.trial_eligible,
            "trialUsed": self.trial_used,
            "serverNowMs": self.server_now_ms,
            "fetchedAtMs": self.fetched_at_ms,
            "lastSeenLocalMs": self.last_seen_local_ms,
        })
    }

    pub fn effective_now_ms(&self, now_local_ms: i64) -> i64 {
        now_local_ms.max(self.last_seen_local_ms)
    }

    pub fn advanced_clock(&self, now_local_ms: i64) -> Self {
        let mut e = self.clone();
        // 水位只前进不后退；联网刷新（from_json）会把水位重置为本次 fetchedAt
        e.last_seen_local_ms = e.last_seen_local_ms.max(now_local_ms);
        e
    }

    pub fn is_trial(&self) -> bool {
        self.status == "trialing"
    }

    pub fn is_active(&self) -> bool {
        self.status == "active"
    }

    /// 授权判定（与 C++ activeAt 逐分支一致）。
    pub fn active_at(&self, now_local_ms: i64) -> bool {
        if !self.licensed {
            return false;
        }
        // 服务端紧急回滚（subscription_enforced=0）：licensed+无 subscription 块 → 放行
        if !self.enforced {
            return true;
        }
        // 管理员/开发者：免订阅
        if self.is_staff {
            return true;
        }
        let now = self.effective_now_ms(now_local_ms);
        // 时钟回拨 > 5min：快照不可信，保守失败等联网刷新
        if now_local_ms + CLOCK_ROLLBACK_TOLERANCE_MS < self.last_seen_local_ms {
            return false;
        }
        if !self.is_active() && !self.is_trial() {
            return false;
        }
        if self.period_end_ms <= 0 {
            // 服务端说有效却没给到期时间：不判过期，交给服务端
            return true;
        }
        // 到期 + 72h 离线宽限（严格小于：边界那一刻已过期）
        now < self.period_end_ms + OFFLINE_GRACE_MS
    }

    pub fn status_label(&self) -> &'static str {
        if self.is_staff {
            return "免订阅";
        }
        if !self.licensed {
            return "未订阅"; // 优先展示 reason（UI 另拿）
        }
        if !self.enforced {
            return "订阅校验已关闭";
        }
        if self.is_trial() {
            return "试用中";
        }
        if self.is_active() {
            return "订阅中";
        }
        "已授权"
    }

    pub fn detail_label(&self) -> String {
        if self.is_staff {
            return "免订阅，不受限制".to_string();
        }
        if !self.licensed {
            return if self.reason.is_empty() {
                "该功能需要订阅后使用".to_string()
            } else {
                self.reason.clone()
            };
        }
        if !self.enforced {
            return "服务端已关闭订阅校验，所有功能免费开放".to_string();
        }
        let end = if self.period_end_ms > 0 {
            Utc.timestamp_millis_opt(self.period_end_ms)
                .single()
                .map(|dt| dt.format("%Y-%m-%d").to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        if self.is_trial() {
            let mut s = String::from("试用中");
            if self.days_left > 0 {
                s += &format!("，剩余 {} 天", self.days_left);
            }
            if !end.is_empty() {
                s += &format!("，到期 {end}");
            }
            return s;
        }
        if self.is_active() {
            let mut s = if self.plan_name.is_empty() {
                "订阅有效".to_string()
            } else {
                self.plan_name.clone()
            };
            if self.days_left > 0 {
                s += &format!("，剩余 {} 天", self.days_left);
            }
            if !end.is_empty() {
                s += &format!("，到期 {end}");
            }
            return s;
        }
        "已授权".to_string()
    }
}

fn number_of(value: &serde_json::Value) -> i64 {
    match value {
        serde_json::Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        serde_json::Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

/// 解析服务端时间 → 毫秒；解析不出返回 0（绝不用本机时间冒充）。
fn time_value(value: &serde_json::Value) -> i64 {
    match value {
        serde_json::Value::Number(n) => {
            let n = n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0);
            if n <= 0 {
                return 0;
            }
            if n < 100_000_000_000 {
                n * 1000
            } else {
                n
            }
        }
        serde_json::Value::String(s) => time_string(s),
        _ => 0,
    }
}

fn time_string(s: &str) -> i64 {
    let s = s.trim();
    if s.is_empty() {
        return 0;
    }
    if let Ok(n) = s.parse::<i64>() {
        if n <= 0 {
            return 0;
        }
        return if n < 100_000_000_000 { n * 1000 } else { n };
    }
    // ISO 8601（服务端 entitlement.serverTime 的格式）
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return dt.timestamp_millis();
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.fZ", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            return Utc.from_utc_datetime(&naive).timestamp_millis();
        }
    }
    // SQLite datetime('now')：UTC，无时区后缀
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Utc.from_utc_datetime(&naive).timestamp_millis();
    }
    // 只有日期：当天 23:59:59 UTC
    if let Ok(date) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if let Some(end) = date.and_hms_opt(23, 59, 59) {
            return Utc.from_utc_datetime(&end).timestamp_millis();
        }
    }
    0
}

fn normalized_status(raw: &str) -> String {
    let s = raw.trim().to_lowercase();
    match s.as_str() {
        "trialing" | "trial" => "trialing",
        "active" => "active",
        "expired" => "expired",
        // 未知枚举一律按 none（不认得的 status 不放行）
        _ => "none",
    }
    .to_string()
}

fn legacy_level_label(level: &str) -> String {
    match level.trim().to_lowercase().as_str() {
        "vip" => "高级会员",
        "svip" => "特权会员",
        "normal" => "普通用户",
        _ => "",
    }
    .to_string()
}

fn days_left_from(period_end_ms: i64, server_now_ms: i64, fetched_at_ms: i64, server_days_left: i64) -> i64 {
    if server_days_left > 0 {
        return server_days_left;
    }
    if period_end_ms <= 0 {
        return 0;
    }
    let reference = if server_now_ms > 0 {
        server_now_ms
    } else {
        fetched_at_ms
    };
    if reference <= 0 {
        return 0;
    }
    let diff = period_end_ms - reference;
    if diff <= 0 {
        return 0;
    }
    (diff + DAY_MS - 1) / DAY_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entitlement_json() -> serde_json::Value {
        serde_json::json!({
            "licensed": true,
            "enforced": true,
            "isStaff": false,
            "serverTime": "2026-11-19T12:00:00.000Z",
            "subscription": {
                "status": "active",
                "planCode": "monthly",
                "planName": "月度订阅",
                "periodStart": "2026-11-01T00:00:00.000Z",
                "periodEnd": "2026-12-01T00:00:00.000Z",
                "daysLeft": 12,
                "source": "order",
                "autoRenew": false
            }
        })
    }

    #[test]
    fn from_json_parses_active_subscription() {
        let e = Entitlement::from_json(&entitlement_json(), 1_700_000_000_000);
        assert!(e.licensed);
        assert_eq!(e.status, "active");
        assert_eq!(e.plan_name, "月度订阅");
        assert_eq!(e.days_left, 12);
        assert_eq!(e.period_end_ms, time_string("2026-12-01T00:00:00.000Z"));
        assert!(e.active_at(1_700_000_000_000));
    }

    #[test]
    fn expired_subscription_is_inactive_but_inside_grace() {
        let mut json = entitlement_json();
        let now = time_string("2026-11-19T12:00:00.000Z");
        // 到期 1 天：宽限内仍放行
        json["subscription"]["periodEnd"] = serde_json::json!(now - 24 * 3600 * 1000);
        let e = Entitlement::from_json(&json, now);
        assert!(e.active_at(now));
        // 宽限边界（+72h 整）→ 过期
        json["subscription"]["periodEnd"] = serde_json::json!(now - 72 * 3600 * 1000);
        let e = Entitlement::from_json(&json, now);
        assert!(!e.active_at(now));
    }

    #[test]
    fn staff_is_always_licensed_unless_server_says_no() {
        let mut json = entitlement_json();
        json["isStaff"] = serde_json::json!(true);
        json["subscription"]["status"] = serde_json::json!("none");
        json["subscription"]["periodEnd"] = serde_json::json!(0);
        let now = time_string("2026-11-19T12:00:00.000Z");
        let e = Entitlement::from_json(&json, now);
        assert!(e.active_at(now));
        json["licensed"] = serde_json::json!(false);
        let e = Entitlement::from_json(&json, now);
        assert!(!e.active_at(now));
    }

    #[test]
    fn clock_rollback_fails_closed() {
        let json = entitlement_json();
        let now = time_string("2026-11-19T12:00:00.000Z");
        let mut e = Entitlement::from_json(&json, now + 10 * 60 * 1000); // 水位高 10 分钟
        assert!(!e.active_at(now)); // 回拨 > 5min → 保守失败
        e = Entitlement::from_json(&json, now + 4 * 60 * 1000); // 水位高 4 分钟
        assert!(e.active_at(now)); // 5min 以内 → 正常
    }

    #[test]
    fn cache_roundtrip_keeps_conservative_defaults() {
        let e = Entitlement::from_cache_json(&serde_json::json!({}));
        assert!(!e.licensed);
        assert_eq!(e.status, "none");
        assert!(e.enforced);
        let cache = e.to_cache_json();
        let e2 = Entitlement::from_cache_json(&cache);
        assert_eq!(e, e2);
    }

    #[test]
    fn time_parsing_formats() {
        let expected = Utc
            .with_ymd_and_hms(2026, 12, 1, 0, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis();
        assert_eq!(time_string("2026-12-01T00:00:00.000Z"), expected);
        assert_eq!(time_string("2026-12-01 00:00:00"), expected);
        let date_only = time_string("2026-12-01");
        assert_eq!(date_only % (24 * 3600 * 1000), 24 * 3600 * 1000 - 1000); // 23:59:59 UTC
        assert_eq!(time_string("not-a-date"), 0);
        assert_eq!(time_string("1700000000"), 1_700_000_000_000); // 秒 → 毫秒
        assert_eq!(time_string("1700000000000"), 1_700_000_000_000); // 毫秒原样
    }

    #[test]
    fn unknown_status_is_none() {
        assert_eq!(normalized_status("TRIALING"), "trialing");
        assert_eq!(normalized_status("bogus"), "none");
        assert_eq!(normalized_status(""), "none");
    }

    #[test]
    fn legacy_fields_do_not_grant() {
        let json = serde_json::json!({
            "licensed": true,
            "enforced": true,
            "vipLevel": "svip",
            "vipExpireAt": "2999-12-31T00:00:00.000Z"
            // 没有 subscription 块
        });
        let now = time_string("2026-11-19T12:00:00.000Z");
        let e = Entitlement::from_json(&json, now);
        assert_eq!(e.status, "none"); // 保守：没有 subscription 块 → 不放行
        assert!(!e.active_at(now));
        assert_eq!(e.plan_name, "特权会员"); // 展示补全
    }
}
