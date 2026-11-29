//! kun-app 单元测试：config（设置迁移、相似度、域名白名单）与 crypto（协议向量）。

use std::sync::Mutex;

use kun_app::config::{client_config, settings::AppSettings};

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn settings_preserve_cminusplus_field_names() {
    // settings.json 的磁盘键必须是 camelCase（与 C++ 逐字一致）
    let mut settings = AppSettings::default();
    settings.ui_transparency = 0.5;
    settings.settings_version = 4;
    let json = serde_json::to_string(&settings).unwrap();
    assert!(json.contains("\"uiTransparency\":0.5"));
    assert!(json.contains("\"settingsVersion\":4"));
    assert!(json.contains("\"edlEraseSentinelWaitMs\":350"));
}

#[test]
fn legacy_json_missing_fields_uses_cminusplus_defaults() {
    // 老配置文件没有 settingsVersion / envCheckEnabled：必须拿到 1 / false，并触发迁移
    let old = r#"{"uiTransparency": 0.38}"#;
    let mut settings: AppSettings = serde_json::from_str(old).unwrap();
    assert_eq!(settings.ui_transparency, 0.38); // 保留用户已有值
    assert_eq!(settings.settings_version, 1);
    assert!(!settings.env_check_enabled);
    settings.migrate();
    assert_eq!(settings.ui_transparency, 1.0); // v1→v2 撤掉白底层
    assert_eq!(settings.settings_version, 4);
    assert!(!settings.env_check_enabled);
}

#[test]
fn migrate_is_idempotent() {
    let mut settings = AppSettings::default();
    assert_eq!(settings.settings_version, 1);
    settings.migrate();
    settings.migrate();
    assert_eq!(settings.settings_version, 4);
    assert_eq!(settings.ui_transparency, 1.0);
}

#[test]
fn edl_slice_bytes_flips_with_compat_mode() {
    let mut settings = AppSettings::default();
    assert_eq!(settings.edl_slice_bytes(), 64 * 1024 * 1024);
    settings.engine_compat_mode = true;
    assert_eq!(settings.edl_slice_bytes(), 8 * 1024 * 1024);
}

#[test]
fn mtk_packet_delay_flips_with_compat_mode() {
    let mut settings = AppSettings::default();
    assert_eq!(settings.mtk_packet_delay_ms(), 0);
    settings.engine_compat_mode = true;
    assert_eq!(settings.mtk_packet_delay_ms(), 3);
}

#[test]
fn effective_threads_auto_mode_is_at_least_two() {
    let settings = AppSettings::default();
    assert!(settings.effective_threads() >= 2);
    let mut pinned = AppSettings::default();
    pinned.engine_threads = 8;
    assert_eq!(pinned.effective_threads(), 8);
}

#[test]
fn similarity_lcs_based() {
    assert_eq!(AppSettings::similarity("abc", "abc"), 1.0);
    assert_eq!(AppSettings::similarity("", "abc"), 0.0);
    assert_eq!(AppSettings::similarity("wallpaper.png", "wallpaper2.png") > 0.8, true);
    assert_eq!(AppSettings::similarity("aaaaaaaaaaaaaa", "bbbbbbbbbbbbbbb"), 0.0);
}

#[test]
fn trusted_host_rules() {
    assert!(client_config::is_trusted_host("https://kunawa.cn"));
    assert!(client_config::is_trusted_host("https://www.kunawa.cn"));
    assert!(client_config::is_trusted_host("https://cdn.static.kunawa.cn"));
    assert!(!client_config::is_trusted_host("https://kunawa.cn.evil.com"));
    assert!(!client_config::is_trusted_host("https://notkunawa.cn"));
    assert!(client_config::is_trusted_host("http://127.0.0.1:8080"));
    assert!(client_config::is_trusted_host("http://192.168.1.23"));
    assert!(client_config::is_trusted_host("http://10.0.0.8"));
    assert!(client_config::is_trusted_host("http://172.16.5.4"));
    assert!(!client_config::is_trusted_host("http://11.0.0.1"));
    assert!(client_config::is_trusted_host("http://router.local"));
    // 明文远程地址：归一化层直接拒绝
    assert_eq!(client_config::normalize("http://kunawa.cn"), None);
    assert_eq!(client_config::normalize("kunawa.cn"), Some("https://kunawa.cn".to_string()));
    assert_eq!(client_config::normalize("https://kunawa.cn/"), Some("https://kunawa.cn".to_string()));
    // http 本地地址放行
    assert_eq!(client_config::normalize("http://127.0.0.1:8080/"), Some("http://127.0.0.1:8080".to_string()));
}

#[test]
fn insecure_remote_detection() {
    assert!(client_config::is_insecure_remote("http://kunawa.cn"));
    assert!(!client_config::is_insecure_remote("https://kunawa.cn"));
    assert!(!client_config::is_insecure_remote("http://192.168.0.1"));
}
