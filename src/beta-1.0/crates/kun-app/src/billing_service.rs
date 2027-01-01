//! 登录闸门 / 订阅兼容层 —— 移植自 `kc/billing/{SubscriptionGate,SubscriptionService}.cpp`
//! 与 `kc/auth/MembershipService.cpp`。
//!
//! · Gate：设备与刷机功能要求**已登录且订阅有效**（2026-12-26 恢复订阅校验：
//!   未订阅 / 订阅到期时统一提示「尊敬的用户您还没有订阅无法使用该功能」，
//!   原订阅购买页面已按用户要求删除）；
//! · Service：缓存 → 闸门预热 → 服务端刷新（entitlement / plans / orders / 下单 / 兑换 / 试用）；
//! · `KC_SKIP_LICENSE=1` 是排障开关（CI / 本地联调用，正常发行版不要设）。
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
/// 未订阅 / 订阅到期时给用户看的统一提示（原订阅页面已删除，只弹这句）。
pub const NO_SUBSCRIPTION_MESSAGE: &str = "尊敬的用户您还没有订阅无法使用该功能";
const CACHE_XOR_KEY: &[u8] = b"KunClient-subscription-cache-obfuscation-key";

pub fn unix_now_ms() -> i64 {
    crate::time_util::unix_now_ms()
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
    crate::json_util::str_field(v, key)
}

fn first_nonempty(a: String, b: String) -> String {
    crate::json_util::first_nonempty(a, b)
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
        let now = unix_now_ms();
        s.entitlement = entitlement.advanced_clock(now);
        s.logged_in = logged_in;
        // 订阅有效就清掉旧的拦截提示；无效时保持原样（下次 ensure 会重新记录）。
        if logged_in && s.entitlement.active_at(now) {
            s.notice = None;
        }
    }

    pub fn clear(&self) {
        let mut s = self.inner.lock().unwrap();
        *s = GateState::default();
    }

    pub fn is_active(&self) -> bool {
        if license_skipped() {
            return true;
        }
        let s = self.inner.lock().unwrap();
        if !s.logged_in {
            return false;
        }
        s.entitlement.active_at(unix_now_ms())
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

    /// 功能闸门：未登录 → 提示先登录；已登录但无有效订阅 → 弹窗提示未订阅；
    /// 订阅有效（或服务端关闭订阅校验 / 管理员）→ 放行。
    pub fn ensure(&self, module: &str, action: &str) -> bool {
        if license_skipped() {
            return true;
        }
        let mut s = self.inner.lock().unwrap();
        let module_name = if module.is_empty() { action.to_string() } else { module.to_string() };
        if !s.logged_in {
            s.notice = Some(BlockedNotice {
                module: module_name,
                reason: "请先登录后再使用该功能".to_string(),
                logged_out: true,
            });
            return false;
        }
        // 保留 advanced_clock 调用来记录 last_seen，兼容离线宽限判定。
        let now = unix_now_ms();
        let e = s.entitlement.advanced_clock(now);
        s.entitlement.last_seen_local_ms = e.last_seen_local_ms;
        if !s.entitlement.active_at(now) {
            s.notice = Some(BlockedNotice {
                module: module_name,
                reason: NO_SUBSCRIPTION_MESSAGE.to_string(),
                logged_out: false,
            });
            return false;
        }
        s.notice = None;
        true
    }

    pub fn take_blocked_notice(&self) -> Option<BlockedNotice> {
        self.inner.lock().unwrap().notice.take()
    }
}

/// CI / 排障总开关（与 C++ `qgetenv("KC_SKIP_LICENSE")` 同口径：
/// 只认精确 `1` 或大小写不敏感的 `true`，其它值一律照常校验）。
pub fn license_skipped() -> bool {
    match std::env::var("KC_SKIP_LICENSE") {
        Ok(v) => {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true")
        }
        Err(_) => false,
    }
}

/// 用登录响应里下发的 `entitlement` 立即同步闸门（不等网络刷新那几秒被误拦）。
pub fn sync_gate_from_entitlement(entitlement_value: &Value, logged_in: bool) {
    let e = Entitlement::from_json(entitlement_value, unix_now_ms());
    default_gate().sync(&e, logged_in);
}

/// 环境变量：界面进程（kun-ui）拉起 CLI 子进程（kunclient-cli）时，用它告诉子进程
/// 「父进程当前已登录」。
///
/// 背景（2026-12-26 用户反馈「已登录，读取分区却提示请先登录后再使用该功能」）：
/// 登录窗的「记住登录凭证」默认不勾 —— 不勾时登录成功只在内存里留 token，不写 `login.dat`；
/// 而 CLI 子进程的登录闸门启动时只认 `login.dat`（`AuthSession::restore()`），于是判成未登录。
/// 界面拉起 CLI 时只要自己闸门处于已登录状态就带上这个变量（值为 "1"）。
/// 它**只代表登录态**：订阅是否有效仍由子进程读 `subscription.dat` 判定，没有绕过订阅校验。
pub const UI_SESSION_ENV: &str = "KUN_UI_SESSION_LOGGED_IN";

/// CLI 子进程读：父进程（界面）是否已登录（只认精确的 `1`）。
pub fn parent_session_logged_in() -> bool {
    match std::env::var(UI_SESSION_ENV) {
        Ok(v) => v.trim() == "1",
        Err(_) => false,
    }
}

/// 界面进程读：当前闸门是否处于「已登录」状态（拉起 CLI 子进程时用来传登录态）。
pub fn gate_logged_in() -> bool {
    default_gate().logged_in()
}

/// 启动时只读本地 `subscription.dat` 缓存预热闸门（不发网络）。
///
/// 与 C++ `SubscriptionService::primeGateFromCache()` 对应：进程刚起来、还没登录时，
/// 靠上次落盘的权益快照决定放行，避免必须联网才能用。
pub fn prime_gate_from_cache(logged_in: bool) -> bool {
    let path = crate::config::paths::combine("subscription.dat");
    let Ok(text) = std::fs::read_to_string(&path) else {
        default_gate().sync(&Entitlement::default(), logged_in);
        return false;
    };
    let Some(plain) = deobfuscate_cache(&text) else {
        default_gate().sync(&Entitlement::default(), logged_in);
        return false;
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&plain) else {
        default_gate().sync(&Entitlement::default(), logged_in);
        return false;
    };
    let e = Entitlement::from_cache_json(&doc);
    default_gate().sync(&e, logged_in);
    true
}

/// 把当前权益快照写进本地缓存（登录/刷新成功后调用）。
pub fn persist_entitlement_cache(entitlement_value: &Value) {
    let e = Entitlement::from_json(entitlement_value, unix_now_ms());
    let path = crate::config::paths::combine("subscription.dat");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let plain = serde_json::to_vec(&e.to_cache_json()).unwrap_or_default();
    let tmp = path.with_extension("dat.tmp");
    if std::fs::write(&tmp, obfuscate_cache(&plain).as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// 登出：清闸门 + 删缓存（与 C++ `clearForLogout` 一致）。
pub fn clear_gate_for_logout() {
    default_gate().clear();
    let _ = std::fs::remove_file(crate::config::paths::combine("subscription.dat"));
}

/// UI 侧取「待提示的拦截记录」：命中一次就消费掉，避免反复弹窗。
pub fn take_blocked_notice() -> Option<BlockedNotice> {
    default_gate().take_blocked_notice()
}

/// 当前闸门快照（用于状态栏展示真实订阅状态，而不是把用户名当会员等级）。
pub fn gate_snapshot() -> Entitlement {
    default_gate().snapshot()
}

pub fn gate_is_active() -> bool {
    default_gate().is_active()
}

/// MembershipService 兼容层：worker 线程调用，不发网络、不碰 UI。
pub struct MembershipService;

/// 当前登录用户的角色（全局，登录/登出时更新）。
///
/// 以前 `set_user` 直接丢弃 role 参数，导致客户端根本不知道用户是不是管理员，
/// 「按角色控制功能」无从谈起。现在单独存一份，供 `permissions` 判定使用。
static CURRENT_ROLE: std::sync::RwLock<crate::permissions::Role> =
    std::sync::RwLock::new(crate::permissions::Role::Unknown);

/// 读取当前角色（拿不到锁时按最保守的 Unknown 处理）。
pub fn current_role() -> crate::permissions::Role {
    CURRENT_ROLE.read().map(|r| *r).unwrap_or(crate::permissions::Role::Unknown)
}

/// 角色缓存文件：重启后不必等一次网络请求才知道自己是不是管理员。
fn role_cache_path() -> std::path::PathBuf {
    crate::config::paths::combine("account-role.json")
}

/// 登录成功后把角色落盘（供下次启动恢复）。
pub fn persist_role(role: crate::permissions::Role) {
    let value = match role {
        crate::permissions::Role::Developer => "developer",
        crate::permissions::Role::Admin => "admin",
        crate::permissions::Role::User => "user",
        // 不落盘 Unknown —— 没登录就不该有记录。
        crate::permissions::Role::Unknown => return,
    };
    let doc = serde_json::json!({ "role": value });
    let path = role_cache_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, doc.to_string());
}

/// 启动时从缓存恢复角色。`logged_in=false` 时直接清空，不给任何特权。
pub fn prime_role_from_cache(logged_in: bool) {
    if !logged_in {
        clear_role_cache();
        return;
    }
    let parsed = std::fs::read_to_string(role_cache_path())
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|v| v.get("role").and_then(|r| r.as_str()).map(str::to_string))
        .map(|r| crate::permissions::Role::parse(&r))
        .unwrap_or(crate::permissions::Role::Unknown);
    if let Ok(mut guard) = CURRENT_ROLE.write() {
        *guard = parsed;
    }
}

/// 清除角色缓存（登出时调用）。
pub fn clear_role_cache() {
    let _ = std::fs::remove_file(role_cache_path());
    if let Ok(mut guard) = CURRENT_ROLE.write() {
        *guard = crate::permissions::Role::Unknown;
    }
}

/// 判定一个功能当前是否可用。`logged_in` 由闸门状态决定。
pub fn check_feature(feature: crate::permissions::Feature) -> crate::permissions::Verdict {
    let logged_in = default_gate().logged_in();
    crate::permissions::check(current_role(), logged_in, feature)
}

impl MembershipService {
    pub fn user_name() -> String {
        String::new() // 订阅体系下账号信息归 AuthSession，保留旧签名的空实现
    }

    /// 记录当前登录用户与角色。空 role 视为 Unknown（不升级权限）。
    pub fn set_user(_username: &str, role: &str, _signature: &str) {
        let parsed = crate::permissions::Role::parse(role);
        if let Ok(mut guard) = CURRENT_ROLE.write() {
            *guard = parsed;
        }
        // 落盘供下次启动恢复；Unknown 不写（见 persist_role）。
        persist_role(parsed);
    }

    /// 登出时清空角色 —— 否则上一个用户的管理员权限会留给下一个人。
    pub fn clear_user() {
        clear_role_cache();
    }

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
            enforced: true,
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
    fn gate_denies_expired_entitlement_with_subscription_notice() {
        let gate = SubscriptionGate::new();
        // 2026-12-26 起恢复订阅校验：订阅已过期（超过 72h 离线宽限）必须拦截，
        // 并给出统一的未订阅提示文案。
        let expired = Entitlement {
            licensed: true,
            enforced: true,
            status: "active".to_string(),
            period_end_ms: unix_now_ms() - 100 * 3_600_000,
            server_now_ms: unix_now_ms(),
            last_seen_local_ms: unix_now_ms(),
            ..Default::default()
        };
        gate.sync(&expired, true);
        assert!(!gate.is_active());
        assert!(!gate.ensure("EDL", "写入分区"));
        let notice = gate.take_blocked_notice().unwrap();
        assert_eq!(notice.reason, NO_SUBSCRIPTION_MESSAGE);
        assert!(!notice.logged_out);
        // 登录了但服务端判定没有订阅（licensed=false）同样拦截。
        let unlicensed = Entitlement {
            licensed: false,
            enforced: true,
            status: "none".to_string(),
            ..Default::default()
        };
        gate.sync(&unlicensed, true);
        assert!(!gate.is_active());
        assert!(!gate.ensure("EDL", "写入分区"));
        assert_eq!(gate.take_blocked_notice().unwrap().reason, NO_SUBSCRIPTION_MESSAGE);
    }

    #[test]
    fn gate_allows_when_enforcement_rolled_back() {
        let gate = SubscriptionGate::new();
        // 服务端紧急回滚：licensed=true 且 enforced=false → 放行。
        let rolled_back = Entitlement {
            licensed: true,
            enforced: false,
            ..Default::default()
        };
        gate.sync(&rolled_back, true);
        assert!(gate.ensure("EDL", "写入分区"));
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
