//! 简易内存滑动窗口限流（Node makeLimiter 的移植）。
//! 窗口存毫秒时间戳；进程重启清零；超过 20000 key 时粗粒度清理。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct RateLimiter {
    max: usize,
    window: Duration,
    hits: Mutex<HashMap<String, Vec<Instant>>>,
}

impl RateLimiter {
    pub fn new(max: usize, window: Duration) -> Self {
        Self { max, window, hits: Mutex::new(HashMap::new()) }
    }

    /// 返回 true = 放行并记入一次；false = 超限。
    pub fn hit(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut hits = self.hits.lock().unwrap();
        let arr = hits.entry(key.to_string()).or_default();
        arr.retain(|t| now.duration_since(*t) <= self.window);
        if arr.len() >= self.max {
            // 粗粒度防内存膨胀
            if hits.len() > 20_000 {
                hits.retain(|_, v| v.last().map(|t| now.duration_since(*t) <= self.window).unwrap_or(false));
            }
            return false;
        }
        arr.push(now);
        true
    }

    /// 退额度（Node hit.refund）
    pub fn refund(&self, key: &str) {
        let mut hits = self.hits.lock().unwrap();
        if let Some(arr) = hits.get_mut(key) {
            arr.pop();
        }
    }
}

/// 全局限流器集合（字段名与 Node 版一一对应）
pub struct Limiters {
    pub api: RateLimiter,         // 600/分钟/IP
    pub login_ip: RateLimiter,    // 20/10min/IP
    pub login_user: RateLimiter,  // 8/10min/(IP+账号)
    pub register: RateLimiter,    // 5/小时/IP
    pub code: RateLimiter,        // 8/小时/IP
    pub version: RateLimiter,     // 120/分钟/IP
    pub key_login: RateLimiter,   // 10/10min/IP
    // 订阅侧限流
    pub order: RateLimiter,       // 10/10min/IP
    pub redeem: RateLimiter,      // 10/10min/账号
    pub trial: RateLimiter,       // 5/10min/IP
    pub pay_confirm: RateLimiter, // 30/10min/IP
    pub anon_env: RateLimiter,    // 10/10min/IP
    pub account_delete: RateLimiter, // 5/10min/账号（自助注销的密码尝试）
}

impl Default for Limiters {
    fn default() -> Self {
        Self {
            api: RateLimiter::new(600, Duration::from_secs(60)),
            login_ip: RateLimiter::new(20, Duration::from_secs(10 * 60)),
            login_user: RateLimiter::new(8, Duration::from_secs(10 * 60)),
            register: RateLimiter::new(5, Duration::from_secs(3600)),
            code: RateLimiter::new(8, Duration::from_secs(3600)),
            version: RateLimiter::new(120, Duration::from_secs(60)),
            key_login: RateLimiter::new(10, Duration::from_secs(10 * 60)),
            order: RateLimiter::new(10, Duration::from_secs(10 * 60)),
            redeem: RateLimiter::new(10, Duration::from_secs(10 * 60)),
            trial: RateLimiter::new(5, Duration::from_secs(10 * 60)),
            pay_confirm: RateLimiter::new(30, Duration::from_secs(10 * 60)),
            anon_env: RateLimiter::new(10, Duration::from_secs(10 * 60)),
            account_delete: RateLimiter::new(5, Duration::from_secs(10 * 60)),
        }
    }
}
