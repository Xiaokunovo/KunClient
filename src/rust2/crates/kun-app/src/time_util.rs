//! 时间小工具（`kun-app` 内部共用）。
//!
//! `unix_now_ms` 原先在 `auth`、`billing_service`、`diag_extra`、`net` 各写一份
//! （其中 `net` 返回 `u64`）。统一到这里，各模块保留同名薄包装以免改动调用点。

use std::time::{SystemTime, UNIX_EPOCH};

/// 当前 Unix 毫秒（`i64`）。取不到系统时间时返回 0，不 panic。
pub fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 当前 Unix 毫秒（`u64`，`net` 的签名时间戳用）。
pub fn unix_now_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_are_monotonic_and_agree() {
        let a = unix_now_ms();
        let b = unix_now_ms();
        assert!(b >= a, "时间不应倒退");
        assert!(a > 1_700_000_000_000, "应晚于 2023 年（说明取的是真实系统时间）");
        let u = unix_now_ms_u64() as i64;
        assert!((u - b).abs() < 1_000, "两种返回类型的口径应一致");
    }
}
