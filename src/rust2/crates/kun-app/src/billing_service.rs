//! 订阅闸门 / 订阅服务 / 会员兼容层 —— 移植自 `kc/billing/{SubscriptionGate,SubscriptionService}.cpp`
//! 与 `kc/auth/MembershipService.cpp`。
//!
//! · Gate：worker 线程只读快照，未登录一律拒绝，ensure() 记录一条 UI 可轮询的拦截；
//! · Service：缓存 → 闸门预热 → 服务端刷新（entitlement / plans / orders / 下单 / 兑换 / 试用）；
//! · `KC_SKIP_LICENSE=1` 是 CI/排障总开关，只认精确值 "1"。
//!
//! 缓存为 `KC1.` + base64(fixed-key XOR(JSON))，同 login.dat 口径——**混淆不是加密**。
//! 网络通过 [`BillingTransport`] 注入，测试用内存假传输，不需要真实服务器。

use std::path::PathBuf;
use std::sync::Mutex;

use base64::Engine;
use serde_json::{json, Value};

use crate::billing::Entitlement;
use crate::net::ApiResult;

const CACHE_MAGIC: &str = "KC1.";
const CACHE_XOR_KEY: &[u8] = b"KunClient-subscription-cache-obfuscation-key";

pub fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn xor_in_place(data: &mut [u8]) {
    for (i, b) in data.iter_mut().enumerate() {
        *b ^= CACHE_XOR_KEY[i % CACHE_XOR_KEY.len()];
    }
}

pub fn obfuscate_cache(plain: &[u8]) -> String {
    let mut bytes = plain.to_vec();
    xor_in_place(&mut bytes);
    format!("{}{}", CACHE_MAGIC, base64::engine::general_purpose::STANDARD.encode(bytes))
}

pub fn deobfuscate_cache(text: &str) -> Option<Vec<u8>> {
    let encoded = text.strip_prefix(CACHE_MAGIC)?;
    let mut bytes = base64::engine::general_purpose::STANDARD.decode(encoded.as_bytes()).ok()?;
    xor_in_place(&mut bytes);
    Some(bytes)
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn first_nonempty(a: String, b: String) -> String {
    if a.is_empty() { b } else { a }
}

// ───────────────────── SubscriptionGate ─────────────────────

#[derive(Debug, Clone, Default)]
pub struct BlockedNotice {
    pub module: String,
    pub reason: String,
    pub logged_out: bool,
}

pub struct SubscriptionGate {
    inner: Mutex<GateState>,
}

#[derive(Default)]
struct GateState {
    entitlement: Entitlement,
    logged_in: bool,
    notice: Option<BlockedNotice>,
}

impl Default for SubscriptionGate {
    fn default() -> Self {
        Self::new()
    }
}

impl SubscriptionGate {
    pub fn new() -> Self {
        Self { inner: Mutex::new(GateState::default()) }
    }

    pub fn sync(&self, entitlement: &Entitlement, logged_in: bool) {
        let mut s = self.inner.lock().unwrap();
        s.entitlement = entitlement.advanced_clock(unix_now_ms());
        s.logged_in = logged_in;
        if logged_in && s.entitlement.active_at(unix_now_ms()) {
            s.notice = None;
        }
    }

    pub fn clear(&self) {
        let mut s = self.inner.lock().unwrap();
        *s = GateState::default();
    }

    pub fn is_active(&self) -> bool {
        let mut s = self.inner.lock().unwrap();
        if !s.logged_in {
            return false;
        }
        let now = unix_now_ms();
        let advanced = s.entitlement.advanced_clock(now);
        let active = advanced.active_at(now);
        s.entitlement.last_seen_local_ms = advanced.last_seen_local_ms;
        active
    }

    pub fn logged_in(&self) -> bool {
        self.inner.lock().unwrap().logged_in
    }

    pub fn snapshot(&self) -> Entitlement {
        let mut s = self.inner.lock().unwrap();
        let now = unix_now_ms();
        let advanced = s.entitlement.advanced_clock(now);
        s.entitlement.last_seen_local_ms = advanced.last_seen_local_ms;
        s.entitlement.clone()
    }

    /// 功能闸门：可用返回 true；不可用记录一条 notice 并返回 false。
    pub fn ensure(&self, module: &str, action: &str) -> bool {
        if skip_license() {
            return true;
        }
        let mut s = self.inner.lock().unwrap();
        let active = if s.logged_in { s.entitlement.active_at(unix_now_ms()) } else { false };
        if active {
            return true;
        }
        let reason = if !s.logged_in {
            "尚未登录".to_string()
        } else {
            let e = &s.entitlement;
            if !e.licensed {
                if e.reason.is_empty() { "当前账号无可用订阅".to_string() } else { e.reason.clone() }
            } else {
                format!("订阅状态：{}", e.status_label())
            }
        };
        s.notice = Some(BlockedNotice {
            module: if module.is_empty() { action.to_string() } else { module.to_string() },
            reason,
            logged_out: !s.logged_in,
        });
        false
    }

    pub fn take_blocked_notice(&self) -> Option<BlockedNotice> {
        self.inner.lock().unwrap().notice.take()
    }
}

fn skip_license() -> bool {
    std::env::var("KC_SKIP_LICENSE").map(|v| v == "1").unwrap_or(false)
}

/// MembershipService 兼容层：worker 线程调用，不发网络、不碰 UI。
pub struct MembershipService;

impl MembershipService {
    pub fn user_name() -> String {
        String::new() // 订阅体系下账号信息归 AuthSession，保留旧签名的空实现
    }
    pub fn set_user(_username: &str, _role: &str, _signature: &str) {}
    pub fn ensure_allowed(module: &str, action: &str) -> bool {
        default_gate().ensure(module, action)
    }
    pub fn guard_and_consume(module: &str, key: &str) -> bool {
        Self::ensure_allowed(module, key)
    }
    pub fn consume(key: &str) -> bool {
        Self::ensure_allowed("", key)
    }
}

fn default_gate() -> &'static SubscriptionGate {
    static GATE: std::sync::OnceLock<SubscriptionGate> = std::sync::OnceLock::new();
    GATE.get_or_init(SubscriptionGate::new)
}

// ───────────────────── PlanInfo / OrderInfo ─────────────────────

#[derive(Debug, Clone, Default)]
pub struct PlanInfo {
    pub code: String,
    pub name: String,
    pub badge: String,
    pub price_cents: i64,
    pub duration_days: i64,
    pub sort: i64,
    pub featured: bool,
}

impl PlanInfo {
    pub fn from_json(v: &Value) -> Self {
        Self {
            code: first_nonempty(str_field(v, "code"), str_field(v, "planCode")),
            name: str_field(v, "name"),
            badge: str_field(v, "badge"),
            price_cents: v.get("priceCents").and_then(Value::as_i64).unwrap_or(0),
            duration_days: v.get("durationDays").and_then(Value::as_i64).unwrap_or(0),
            sort: v.get("sort").and_then(Value::as_i64).unwrap_or(0),
            featured: v.get("featured").and_then(Value::as_bool).unwrap_or(false),
        }
    }
    pub fn price_text(&self) -> String {
        format!("￥{}", self.price_cents as f64 / 100.0)
    }
    pub fn monthly_equivalent_text(&self) -> String {
        if self.duration_days <= 31 || self.price_cents <= 0 {
            return String::new();
        }
        let months = self.duration_days as f64 / 30.0;
        if months <= 0.0 {
            return String::new();
        }
        format!("￥{:.2}/月", self.price_cents as f64 / 100.0 / months)
    }
}

#[derive(Debug, Clone, Default)]
pub struct OrderInfo {
    pub id: i64,
    pub order_no: String,
    pub plan_code: String,
    pub plan_name: String,
    pub status: String,
    pub provider: String,
    pub amount_cents: i64,
    pub pay_url: String,
    pub created_at: String,
    pub paid_at: String,
    pub expires_at_ms: i64,
}

impl OrderInfo {
    pub fn from_json(v: &Value) -> Self {
        Self {
            id: v.get("id").and_then(Value::as_i64).unwrap_or(0),
            order_no: str_field(v, "orderNo"),
            plan_code: str_field(v, "planCode"),
            plan_name: str_field(v, "planName"),
            status: str_field(v, "status"),
            provider: str_field(v, "provider"),
            amount_cents: v.get("amountCents").and_then(Value::as_i64).unwrap_or(0),
            pay_url: str_field(v, "payUrl"),
            created_at: str_field(v, "createdAt"),
            paid_at: str_field(v, "paidAt"),
            expires_at_ms: v.get("expiresAtMs").and_then(Value::as_i64).unwrap_or(0),
        }
    }
    pub fn amount_text(&self) -> String {
        format!("￥{}", self.amount_cents as f64 / 100.0)
    }
    pub fn status_label(&self) -> &'static str {
        match self.status.as_str() {
            "pending" => "待支付",
            "paid" => "已支付",
            "closed" => "已关闭",
            "refunded" => "已退款",
            _ => "未知状态",
        }
    }
    pub fn is_pending(&self) -> bool {
        self.status == "pending"
    }
    pub fn is_paid(&self) -> bool {
        self.status == "paid"
    }
}

// ───────────────────── BillingTransport ─────────────────────

pub trait BillingTransport {
    fn get(&mut self, path: &str) -> ApiResult;
    fn post(&mut self, path: &str, body: &Value) -> ApiResult;
}

pub struct SubscriptionService<T: BillingTransport> {
    transport: T,
    entitlement: Entitlement,
    plans: Vec<PlanInfo>,
    orders: Vec<OrderInfo>,
    dir_override: Option<PathBuf>,
    last_error: String,
}

impl<T: BillingTransport> SubscriptionService<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            entitlement: Entitlement::default(),
            plans: Vec::new(),
            orders: Vec::new(),
            dir_override: None,
            last_error: String::new(),
        }
    }

    pub fn with_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir_override = Some(dir.into());
        self
    }

    pub fn cache_path(&self) -> PathBuf {
        match &self.dir_override {
            Some(d) => d.join("subscription.dat"),
            None => crate::config::paths::combine("subscription.dat"),
        }
    }

    pub fn entitlement(&self) -> &Entitlement {
        &self.entitlement
    }
    pub fn plans(&self) -> &[PlanInfo] {
        &self.plans
    }
    pub fn orders(&self) -> &[OrderInfo] {
        &self.orders
    }
    pub fn last_error(&self) -> &str {
        &self.last_error
    }

    fn data_or_error(res: ApiResult) -> Option<Value> {
        if !res.ok {
            return None;
        }
        let doc = res.body_json()?;
        if !doc.get("success").and_then(Value::as_bool).unwrap_or(false) {
            return None;
        }
        Some(doc.get("data").cloned().unwrap_or(Value::Null))
    }

    /// 只读本地缓存并同步闸门（不发起网络请求）。
    pub fn prime_gate_from_cache(&mut self, logged_in: bool, gate: &SubscriptionGate) -> bool {
        let ok = self.load_cache();
        let fallback = Entitlement::default();
        gate.sync(if ok { &self.entitlement } else { &fallback }, logged_in);
        ok
    }

    fn load_cache(&mut self) -> bool {
        let text = match std::fs::read_to_string(self.cache_path()) {
            Ok(t) => t,
            Err(_) => return false,
        };
        let Some(plain) = deobfuscate_cache(&text) else {
            return false;
        };
        let doc: Value = match serde_json::from_slice(&plain) {
            Ok(v) => v,
            Err(_) => return false,
        };
        self.entitlement = Entitlement::from_cache_json(&doc);
        true
    }

    fn save_cache(&self) {
        let path = self.cache_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = self.entitlement.to_cache_json();
        let plain = serde_json::to_vec(&json).unwrap_or_default();
        let tmp = path.with_extension("dat.tmp");
        if std::fs::write(&tmp, obfuscate_cache(&plain).as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    pub fn clear_for_logout(&mut self, gate: &SubscriptionGate) {
        self.entitlement = Entitlement::default();
        self.plans.clear();
        self.orders.clear();
        let _ = std::fs::remove_file(self.cache_path());
        gate.clear();
    }

    /// 用登录响应已下发的 entitlement 立即同步（避免等网络的那几秒被误拦）。
    pub fn sync_from_session(&mut self, entitlement_value: &Value, logged_in: bool, gate: &SubscriptionGate) {
        self.entitlement = Entitlement::from_json(entitlement_value, unix_now_ms());
        gate.sync(&self.entitlement, logged_in);
    }

    /// 主动刷新 `/api/v2/subscription/me`。
    pub fn refresh(&mut self, logged_in: bool, gate: &SubscriptionGate) -> bool {
        let res = self.transport.get("/api/v2/subscription/me");
        if res.status == 401 || res.error_code == "TOKEN_INVALID" {
            self.clear_for_logout(gate);
            self.last_error = "登录已失效，请重新登录".to_string();
            return false;
        }
        let Some(data) = Self::data_or_error(res) else {
            self.last_error = "订阅信息刷新失败".to_string();
            return false;
        };
        self.entitlement = Entitlement::from_json(&data.get("entitlement").cloned().unwrap_or(data), unix_now_ms());
        self.save_cache();
        gate.sync(&self.entitlement, logged_in);
        self.last_error.clear();
        true
    }

    pub fn load_plans(&mut self) -> bool {
        let Some(data) = Self::data_or_error(self.transport.get("/api/v2/subscription/plans")) else {
            self.last_error = "套餐加载失败".to_string();
            return false;
        };
        let items = data.as_array().cloned().unwrap_or_default();
        self.plans = items.iter().map(PlanInfo::from_json).collect();
        true
    }

    pub fn load_orders(&mut self) -> bool {
        let Some(data) = Self::data_or_error(self.transport.get("/api/v2/subscription/orders")) else {
            self.last_error = "订单加载失败".to_string();
            return false;
        };
        let items = data.as_array().cloned().unwrap_or_default();
        self.orders = items.iter().map(OrderInfo::from_json).collect();
        true
    }

    pub fn create_order(&mut self, plan_code: &str) -> Option<OrderInfo> {
        let body = json!({ "planCode": plan_code });
        let data = Self::data_or_error(self.transport.post("/api/v2/subscription/orders", &body))?;
        let order = data.get("order").cloned().unwrap_or(data);
        let info = OrderInfo::from_json(&order);
        if info.order_no.is_empty() {
            return None;
        }
        self.orders.insert(0, info.clone());
        Some(info)
    }

    pub fn check_order(&mut self, order_id: i64) -> Option<String> {
        let data = Self::data_or_error(self.transport.get(&format!("/api/v2/subscription/orders/{}", order_id)))?;
        let status = str_field(&data, "status");
        if status.is_empty() {
            None
        } else {
            Some(status)
        }
    }

    pub fn redeem(&mut self, code: &str) -> Option<(String, String)> {
        let data = Self::data_or_error(self.transport.post("/api/v2/subscription/redeem", &json!({ "code": code })))?;
        Some((str_field(&data, "planName"), str_field(&data, "periodEnd")))
    }

    pub fn start_trial(&mut self) -> bool {
        Self::data_or_error(self.transport.post("/api/v2/subscription/trial", &json!({}))).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_denies_when_logged_out_and_records_notice() {
        let gate = SubscriptionGate::new();
        assert!(!gate.is_active());
        assert!(!gate.ensure("EDL", "写入分区"));
        let notice = gate.take_blocked_notice().unwrap();
        assert_eq!(notice.module, "EDL");
        assert!(notice.logged_out);
        assert!(gate.take_blocked_notice().is_none());
    }

    #[test]
    fn gate_allows_active_entitlement_and_clears_notice() {
        let gate = SubscriptionGate::new();
        let active = Entitlement {
            licensed: true,
            status: "active".to_string(),
            period_end_ms: unix_now_ms() + 86_400_000,
            server_now_ms: unix_now_ms(),
            ..Default::default()
        };
        gate.sync(&active, true);
        assert!(gate.is_active());
        assert!(gate.ensure("EDL", "写入分区"));
        assert!(gate.take_blocked_notice().is_none());
        gate.clear();
        assert!(!gate.is_active());
    }

    #[test]
    fn cache_roundtrip() {
        let plain = br#"{"licensed":true,"status":"active"}"#;
        let text = obfuscate_cache(plain);
        assert!(text.starts_with("KC1."));
        assert_eq!(deobfuscate_cache(&text).unwrap(), plain.to_vec());
        assert_eq!(deobfuscate_cache("KC1.???"), None);
    }

    struct Fake {
        responses: Vec<ApiResult>,
    }
    impl BillingTransport for Fake {
        fn get(&mut self, _path: &str) -> ApiResult {
            self.responses.remove(0)
        }
        fn post(&mut self, _path: &str, _body: &Value) -> ApiResult {
            self.responses.remove(0)
        }
    }
    fn ok(data: Value) -> ApiResult {
        let body = json!({ "success": true, "data": data });
        ApiResult { ok: true, status: 200, body: body.to_string().into_bytes(), ..Default::default() }
    }

    #[test]
    fn service_refresh_and_plan_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let gate = SubscriptionGate::new();
        let entitlement = json!({
            "licensed": true,
            "subscription": { "status": "active", "periodEnd": "2099-01-01T00:00:00Z" },
            "serverTime": unix_now_ms()
        });
        let mut svc = SubscriptionService::new(Fake {
            responses: vec![ok(json!({ "entitlement": entitlement }))],
        })
        .with_dir(dir.path());
        assert!(svc.refresh(true, &gate));
        assert!(svc.entitlement().licensed);
        assert!(svc.cache_path().exists());

        let mut svc2 = SubscriptionService::new(Fake { responses: vec![] }).with_dir(dir.path());
        assert!(svc2.prime_gate_from_cache(true, &gate));
        assert!(svc2.entitlement().licensed);
    }

    #[test]
    fn plan_and_order_labels() {
        let plan = PlanInfo::from_json(&json!({ "code": "y", "priceCents": 2800, "durationDays": 365 }));
        assert_eq!(plan.price_text(), "￥28");
        assert!(!plan.monthly_equivalent_text().is_empty());
        let order = OrderInfo::from_json(&json!({ "status": "pending", "amountCents": 2800 }));
        assert_eq!(order.status_label(), "待支付");
        assert!(order.is_pending());
        assert_eq!(order.amount_text(), "￥28");
    }
}
