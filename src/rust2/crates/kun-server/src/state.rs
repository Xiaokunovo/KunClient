//! 全局共享状态（Node 版进程内 Map 的对应物；语义与 Node 一致 —— 重启即清零）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::config::Config;
use crate::db::Db;
use crate::mail::Mailer;
use crate::ratelimit::Limiters;

/// 签名会话（Node sigSessions：sid -> { secret, expireAt, usedNonces }）
pub struct SigSession {
    pub secret: String,
    /// 毫秒时间戳（与 Node Date.now() 口径一致）
    pub expire_at_ms: i64,
    pub used_nonces: HashMap<String, i64>,
}

/// 验证码暴力破解计数（Node CODE_FAILS："email|type" -> { n, expireAt(ms) }）
#[derive(Default)]
pub struct CodeFailState {
    pub n: i64,
    pub expire_at_ms: i64,
}

/// 匿名（未登录）环境上报 nonce（Node ANON_ENV_CHALLENGES：nonce -> { ip, v, t }）
#[derive(Clone)]
pub struct AnonChallenge {
    pub ip: String,
    pub expected: String,
    pub t: Instant,
}

pub struct AppState {
    pub config: Config,
    pub db: Arc<Db>,
    pub mail: Arc<Mailer>,
    pub limiters: Limiters,

    pub sig_sessions: Mutex<HashMap<String, SigSession>>,
    pub code_fails: Mutex<HashMap<String, CodeFailState>>,
    /// 多开检测（Node ENV_INSTANCES：userId -> { instanceId -> Instant }）
    pub env_instances: Mutex<HashMap<i64, HashMap<String, Instant>>>,
    /// 防伪校验答案（Node ENV_CHALLENGE_ANSWERS：nonce -> { v, t }）
    pub challenge_answers: Mutex<HashMap<String, (String, Instant)>>,
    /// 匿名挑战
    pub anon_challenges: Mutex<HashMap<String, AnonChallenge>>,
    /// 申诉 IP 计数（Node APPEAL_IP_HITS）
    pub appeal_ip_hits: Mutex<HashMap<String, Vec<Instant>>>,
    /// 在线状态（Node LAST_SEEN：userId -> Instant）
    pub last_seen: Mutex<HashMap<i64, Instant>>,
    /// 「脏配置只告警一次」集合
    pub module_warned: Mutex<HashSet<String>>,
    pub env_warned: Mutex<HashSet<String>>,
}

impl AppState {
    pub fn new(config: Config, db: Arc<Db>, mail: Arc<Mailer>) -> Arc<Self> {
        Arc::new(Self {
            config,
            db,
            mail,
            limiters: Limiters::default(),
            sig_sessions: Mutex::new(HashMap::new()),
            code_fails: Mutex::new(HashMap::new()),
            env_instances: Mutex::new(HashMap::new()),
            challenge_answers: Mutex::new(HashMap::new()),
            anon_challenges: Mutex::new(HashMap::new()),
            appeal_ip_hits: Mutex::new(HashMap::new()),
            last_seen: Mutex::new(HashMap::new()),
            module_warned: Mutex::new(HashSet::new()),
            env_warned: Mutex::new(HashSet::new()),
        })
    }
}
