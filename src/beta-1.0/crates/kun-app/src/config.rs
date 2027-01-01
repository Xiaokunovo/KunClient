//! 配置与路径层 —— 移植自 `kc/config/`：
//!   · `AppStatePaths` → [`paths`]：`%LOCALAPPDATA%\KunClientState\…` 状态目录（Root/Legacy/Cache/FindExisting）；
//!   · `ClientConfig`  → [`client_config`]：服务器地址解析（环境变量 > 状态目录 > 程序同目录 > 内嵌，逐级回退），
//!     含官方域名白名单（`is_trusted_host`）与「自定义服务器」环境变量闸门；
//!   · `AppSettings`   → [`settings`]：JSON 持久化的应用设置（默认值与磁盘字段对齐 C++）。
//!
//! 偏差说明：
//!   · `KUN_STATE_ROOT` 环境变量可整体覆盖状态目录（便携/测试用；C++ 没有）；
//!   · `ReadServerUrlFromEmbedded`（Qt 资源 `:/KunClient.config.json`）无对应物，跳过该级；
//!   · 设置的别名键（如 `UiTransparency`）不再接受，只认 camelCase 正名（C++ 仅为历史兼容）。

use std::path::{Path, PathBuf};

pub mod paths {
    use super::*;

    pub const DIR_NAME: &str = "KunClientState";
    pub const LEGACY_DIR_NAME: &str = "KunClient";
    pub const LEGACY2_DIR_NAME: &str = "KunFlashTool";

    /// `%LOCALAPPDATA%` 口径；取不到时退回 home 目录。
    pub fn local_app_data() -> PathBuf {
        if let Ok(env) = std::env::var("LOCALAPPDATA") {
            if !env.trim().is_empty() {
                return PathBuf::from(env);
            }
        }
        dirs_home().unwrap_or_else(|| PathBuf::from("."))
    }

    fn dirs_home() -> Option<PathBuf> {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
    }

    /// 状态目录（自动创建，失败静默——与 C++ 一致，调用方各自容错）。
    pub fn root() -> PathBuf {
        if let Ok(override_dir) = std::env::var("KUN_STATE_ROOT") {
            let path = PathBuf::from(override_dir);
            let _ = std::fs::create_dir_all(&path);
            return path;
        }
        let path = local_app_data().join(DIR_NAME);
        let _ = std::fs::create_dir_all(&path);
        path
    }

    pub fn combine(file_name: &str) -> PathBuf {
        root().join(file_name)
    }

    pub fn cache_root() -> PathBuf {
        let path = root().join("cache");
        let _ = std::fs::create_dir_all(&path);
        path
    }

    pub fn cache(name: &str) -> PathBuf {
        let path = cache_root().join(name);
        let _ = std::fs::create_dir_all(&path);
        path
    }

    pub fn legacy_caches(name: &str) -> Vec<PathBuf> {
        let tmp = std::env::temp_dir();
        let lad = local_app_data();
        vec![
            tmp.join(LEGACY_DIR_NAME).join(name),
            lad.join(LEGACY_DIR_NAME).join(name),
            tmp.join(LEGACY2_DIR_NAME).join(name),
            lad.join(LEGACY2_DIR_NAME).join(name),
        ]
    }

    /// 找到第一个包含 `probe_file` 的缓存目录；旧目录有则整体复制（覆盖式）。
    pub fn resolve_cache(name: &str, legacy_name: &str, probe_file: &str) -> PathBuf {
        let target = cache(name);
        if !probe_file.is_empty() && target.join(probe_file).exists() {
            return target;
        }
        for legacy in legacy_caches(legacy_name) {
            if legacy.join(probe_file).exists() {
                copy_directory(&legacy, &target);
                return target;
            }
        }
        target
    }

    pub fn legacy(file_name: &str) -> PathBuf {
        local_app_data().join(LEGACY_DIR_NAME).join(file_name)
    }

    pub fn legacy2(file_name: &str) -> PathBuf {
        local_app_data().join(LEGACY2_DIR_NAME).join(file_name)
    }

    pub fn find_existing(file_name: &str) -> Option<PathBuf> {
        [combine(file_name), legacy(file_name), legacy2(file_name)]
            .into_iter()
            .find(|p| p.exists())
    }

    fn copy_directory(source: &Path, target: &Path) {
        let Ok(entries) = std::fs::read_dir(source) else {
            return;
        };
        let _ = std::fs::create_dir_all(target);
        for entry in entries.flatten() {
            let destination = target.join(entry.file_name());
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            if file_type.is_dir() {
                copy_directory(&entry.path(), &destination);
            } else if file_type.is_file() {
                if destination.exists() {
                    let _ = std::fs::remove_file(&destination);
                }
                let _ = std::fs::copy(entry.path(), &destination);
            }
        }
    }
}

pub mod client_config {
    use super::*;

    const CONFIG_FILE_NAME: &str = "KunClient.config.json";
    const LOCAL_CONFIG_FILE_NAME: &str = "KunClient.config.local.json";
    const ENV_VAR_NAME: &str = "KUNCLIENT_SERVER_URL";
    const ALLOW_CUSTOM_SERVER_VAR: &str = "KUNCLIENT_ALLOW_CUSTOM_SERVER";

    /// 拼接而非常量（与 C++ 同因：避免落进常量表）；返回官方站点根地址。
    pub fn default_server_url() -> String {
        format!("https://{}{}", "kunawa", ".cn")
    }

    fn official_domains() -> Vec<String> {
        // 必须与 default_server_url 同域，否则自家地址会被判成不可信
        vec![format!("{}{}", "kunawa", ".cn")]
    }

    /// 生效的服务器地址：环境变量（受闸门限制）> 状态目录 > 程序同目录 > 默认值。
    pub fn server_url() -> String {
        resolve_server_url().unwrap_or_else(default_server_url)
    }

    pub fn resolve_server_url() -> Option<String> {
        if let Some(url) = accept(std::env::var(ENV_VAR_NAME).ok().as_deref()) {
            return Some(url);
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let candidates = [
            paths::combine(CONFIG_FILE_NAME),
            paths::legacy(CONFIG_FILE_NAME),
            exe_dir.join(LOCAL_CONFIG_FILE_NAME),
            exe_dir.join(CONFIG_FILE_NAME),
        ];
        for file in candidates {
            if let Some(url) = accept(read_server_url(&file).as_deref()) {
                return Some(url);
            }
        }
        None
    }

    /// 归一化 + 白名单：可信（官方域/本地域）→ Some；显式放行自定义服务器 → Some；
    /// 否则记 LastRejectedServerUrl 并返回 None。
    pub fn accept(url: Option<&str>) -> Option<String> {
        let url = url?;
        let normalized = normalize(url)?;
        if is_trusted_host(&normalized) {
            return Some(normalized);
        }
        if custom_server_allowed() {
            return Some(normalized);
        }
        set_last_rejected_server_url(&normalized);
        None
    }

    pub fn custom_server_allowed() -> bool {
        match std::env::var(ALLOW_CUSTOM_SERVER_VAR) {
            Ok(v) => v == "1" || v.eq_ignore_ascii_case("true"),
            Err(_) => false,
        }
    }

    pub fn is_trusted_host(url: &str) -> bool {
        let Some(host) = host_of(url) else { return false };
        for domain in official_domains() {
            if host == domain || host.ends_with(&format!(".{domain}")) {
                return true;
            }
        }
        is_local_host(&host)
    }

    pub fn is_local_host(host: &str) -> bool {
        let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
        let lower = host.to_lowercase();
        if lower == "localhost" || lower == "127.0.0.1" || lower == "::1" || lower == "0.0.0.0" {
            return true;
        }
        if lower.ends_with(".local") || lower.ends_with(".lan") || lower.ends_with(".internal") {
            return true;
        }
        let parts: Vec<&str> = lower.split('.').collect();
        if parts.len() != 4 {
            return false;
        }
        let Ok(a) = parts[0].parse::<u16>() else { return false };
        let Ok(b) = parts[1].parse::<u16>() else { return false };
        a == 10
            || (a == 192 && b == 168)
            || (a == 172 && (16..=31).contains(&b))
            || (a == 169 && b == 254)
    }

    pub fn is_insecure_remote(url: &str) -> bool {
        if !url.to_lowercase().starts_with("http://") {
            return false;
        }
        let Some(host) = host_of(url) else { return true };
        !is_local_host(&host)
    }

    /// trim + 去尾斜杠；裸域名补 https；http 远程地址拒绝。
    pub fn normalize(url: &str) -> Option<String> {
        let mut value = url.trim().to_string();
        if value.is_empty() {
            return None;
        }
        while value.ends_with('/') {
            value.pop();
        }
        let lower = value.to_lowercase();
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            value = format!("https://{value}");
        }
        if is_insecure_remote(&value) {
            return None;
        }
        Some(value)
    }

    fn host_of(url: &str) -> Option<String> {
        // 极简 URL 主机提取：依赖 http(s):// 前缀（Normalize 已保证）
        let after_scheme = url.split_once("://")?.1;
        let authority = after_scheme.split(['/', '?', '#']).next()?;
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        let host = if let Some(rest) = host_port.strip_prefix('[') {
            // IPv6: [::1]:8080
            rest.split(']').next()?.to_string()
        } else {
            host_port.split(':').next()?.to_string()
        };
        let lower = host.to_lowercase();
        if lower.is_empty() {
            None
        } else {
            Some(lower)
        }
    }

    fn read_server_url(file: &Path) -> Option<String> {
        let text = std::fs::read_to_string(file).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        value
            .get("serverUrl")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    fn last_rejected_server_url() -> Option<PathBuf> {
        std::env::var_os("KUN_STATE_ROOT")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
            .map(|dir| dir.join("kunclient_last_rejected_url.txt"))
    }

    fn set_last_rejected_server_url(url: &str) {
        if let Some(path) = last_rejected_server_url() {
            let _ = std::fs::write(path, url);
        }
    }

    pub fn last_rejected() -> Option<String> {
        last_rejected_server_url().and_then(|p| std::fs::read_to_string(p).ok())
    }
}

pub mod settings {
    use serde::{Deserialize, Serialize};
    use std::path::Path;

    use super::paths;

    /// 应用设置（JSON 持久化）。字段名与磁盘 `settings.json` 完全一致；
    /// 缺省字段按 [`Default`] 填充（与 C++ 反序列化初始值语义一致）。
    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct AppSettings {
        pub background_image_path: String,
        pub background_animation: String,
        pub background_opacity: f64,
        pub background_blur: f64,
        pub background_fit: String,
        pub card_opacity: f64,
        pub ui_transparency: f64,
        pub settings_version: i64,
        pub last_loader_dir: String,
        pub sidebar_mode: String,

        pub island_theme: String,
        pub island_radius: i64,
        pub island_collapsed: String,
        pub island_visibility: String,
        pub island_dim: bool,
        pub island_columns: i64,
        pub island_lite_motion: bool,

        pub accent_color: String,
        pub font_file_path: String,

        /// 界面主题："light" / "dark"。
        ///
        /// 以前主题只存在于 Slint 的运行时属性里，切换后提示「本次会话生效」，
        /// 重启就回默认浅色 —— 用户每次开软件都要重设一遍。这里落盘。
        pub theme: String,

        /// 界面字体档位："system" / "yahei" / "simhei" / "mono"。
        ///
        /// 与 `theme` 同理：字体切换以前也是「本次会话生效」。
        pub ui_font: String,

        /// 界面强调色：14 套预设（festive 新岁红·2027 新岁特别版默认 / blue / pink / sky / cyan /
        /// green / lime / teal / indigo / graphite / purple / orange / amber / rose）+ 自定义 #RRGGBB。
        pub ui_accent: String,

        /// 标题栏装饰：是否显示猫耳朵（2026-12-19）。
        pub titlebar_cat_ears: bool,

        /// 2027 新岁：标题栏灯笼 / 「新岁」印章 / 梅花 / 回纹 / 窗花团花 / 飘落花瓣
        /// 总开关（2026-12-22，默认开；在 设置 → 外观 → 标题栏装饰 切换）。
        pub titlebar_newyear: bool,

        /// 2027 新岁：启动问候「新岁启封」是否已看过（看过一次后不再自动弹出；
        /// 点标题栏「新岁」印章可随时重看）。
        pub newyear_greeting_seen: bool,

        /// 旧版顶部任务栏配色（"classic" / "follow"）。标题栏已改为中性底自动跟随，
        /// 字段保留只为兼容旧 settings.json 的反序列化。
        pub titlebar_mode: String,

        pub glass_preset: String,
        pub glass_tint: f64,
        pub glass_frost: f64,
        pub glass_refraction: f64,
        pub glass_dispersion: f64,
        pub glass_highlight: f64,

        pub xiaomi_edl_read_command: String,
        pub xiaomi_edl_pack_order: i64,
        pub xiaomi_edl_write_command: String,
        pub xiaomi_edl_edl_command: String,

        pub legal_accepted_version: i64,
        pub env_check_enabled: bool,

        pub engine_mtk_baud: i64,
        pub engine_threads: i64,
        pub engine_compat_mode: bool,

        pub edl_erase_sentinel_wait_ms: i64,
        pub edl_post_flash_verify: String,
        pub edl_last_connect_mode: String,

        pub assistive_touch: bool,
        pub standby_idle_seconds: i64,
        pub focus_flash_mode: bool,
        pub console_widgets: bool,
        pub pre_flash_backup: bool,

        pub flash_celebration: bool,
        pub pet_enabled: bool,
    }

    impl Default for AppSettings {
        fn default() -> Self {
            Self {
                background_image_path: String::new(),
                background_animation: "KenBurns".to_string(),
                background_opacity: 0.35,
                background_blur: 24.0,
                background_fit: "UniformToFill".to_string(),
                card_opacity: 0.86,
                ui_transparency: 1.0, // 新配置默认不透白（见 C++ 注释）
                settings_version: 1,  // 必须是 1：老配置没有该字段，用默认值才能触发迁移
                last_loader_dir: String::new(),
                sidebar_mode: "expanded".to_string(),

                island_theme: "ink".to_string(),
                island_radius: 26,
                island_collapsed: "auto".to_string(),
                island_visibility: "always".to_string(),
                island_dim: true,
                island_columns: 6,
                island_lite_motion: false,

                accent_color: String::new(),
                font_file_path: String::new(),

                theme: "light".to_string(),
                ui_font: "system".to_string(),
                // 界面强调色：2027 新岁特别版默认「新岁红」festive（14 套预设 + 自定义 #RRGGBB）。
                // 用户在 设置 → 外观 → 主题色 里选；重启后由 main() 恢复。
                ui_accent: "festive".to_string(),
                // 猫耳朵默认关闭（2026-12-24），设置 → 外观 可手动开启
                titlebar_cat_ears: false,
                titlebar_newyear: true,
                newyear_greeting_seen: false,
                titlebar_mode: "follow".to_string(),

                glass_preset: "standard".to_string(),
                glass_tint: 0.58,
                glass_frost: 22.0,
                glass_refraction: 0.55,
                glass_dispersion: 0.35,
                glass_highlight: 1.0,

                xiaomi_edl_read_command: "getvar token".to_string(),
                xiaomi_edl_pack_order: 0, // 已废弃：仅兼容老配置
                xiaomi_edl_write_command: "stage".to_string(),
                xiaomi_edl_edl_command: "oem edl".to_string(),

                legal_accepted_version: 0,
                env_check_enabled: false, // 默认关闭（个人信息单独同意）

                engine_mtk_baud: 115200,
                engine_threads: 0,
                engine_compat_mode: false,

                edl_erase_sentinel_wait_ms: 350,
                edl_post_flash_verify: "sample".to_string(),
                edl_last_connect_mode: String::new(),

                assistive_touch: false,
                standby_idle_seconds: 0,
                focus_flash_mode: false,
                console_widgets: true,
                pre_flash_backup: true,

                flash_celebration: true,
                pet_enabled: true,
            }
        }
    }

    impl AppSettings {
        /// EDL 每次 program 的最大分片（兼容模式 8 MiB，正常 64 MiB）。
        pub fn edl_slice_bytes(&self) -> u64 {
            if self.engine_compat_mode {
                8 * 1024 * 1024
            } else {
                64 * 1024 * 1024
            }
        }

        /// 工作线程数（0 = 自动：可用并行度，最少 2）。
        pub fn effective_threads(&self) -> usize {
            if self.engine_threads > 0 {
                return self.engine_threads as usize;
            }
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(2)
                .max(2)
        }

        /// MTK 传输包间隔（兼容模式 3 ms，正常 0）。
        pub fn mtk_packet_delay_ms(&self) -> u64 {
            if self.engine_compat_mode {
                3
            } else {
                0
            }
        }

        /// 加载：读状态目录 `settings.json`（找不到则尝试旧目录迁移），随后执行迁移。
        pub fn load() -> Self {
            let Some(path) = paths::find_existing("settings.json") else {
                return Self::default();
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                return Self::default();
            };
            let mut settings: AppSettings = serde_json::from_str(&text).unwrap_or_default();
            settings.migrate();
            settings
        }

        /// 强制从磁盘重读（headless/测试用；UI 走单例缓存）。
        pub fn reload() -> Self {
            Self::load()
        }

        pub fn save(&self) -> std::io::Result<()> {
            let path = paths::combine("settings.json");
            let text = serde_json::to_string_pretty(self)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            // 原子落盘：先写临时文件再改名，避免写到一半崩溃把全部设置清空。
            let tmp = paths::combine("settings.json.tmp");
            std::fs::write(&tmp, text)?;
            match std::fs::rename(&tmp, &path) {
                Ok(()) => Ok(()),
                Err(first) => {
                    // Windows rename 不覆盖已有目标：先备份旧文件再替换，失败可回滚。
                    if !path.exists() {
                        let _ = std::fs::remove_file(&tmp);
                        return Err(first);
                    }
                    let bak = paths::combine("settings.json.bak");
                    let _ = std::fs::remove_file(&bak);
                    std::fs::rename(&path, &bak)?;
                    match std::fs::rename(&tmp, &path) {
                        Ok(()) => {
                            let _ = std::fs::remove_file(&bak);
                            Ok(())
                        }
                        Err(second) => {
                            let _ = std::fs::rename(&bak, &path);
                            let _ = std::fs::remove_file(&tmp);
                            Err(second)
                        }
                    }
                }
            }
        }

        /// 老配置升级（幂等）：<2 撤白底层，<3 占位版本，<4 环境检测默认关闭。
        pub fn migrate(&mut self) {
            if self.settings_version < 2 {
                self.ui_transparency = 1.0;
                self.settings_version = 2;
            }
            if self.settings_version < 3 {
                self.settings_version = 3;
            }
            if self.settings_version < 4 {
                self.env_check_enabled = false;
                self.settings_version = 4;
            }
            if self.settings_version < 5 {
                // 2026-12-21：默认主题色从樱花粉改为蓝色；旧配置里没手动换过色的
                // （仍是默认 pink 或空串）统一迁到蓝色。
                if self.ui_accent.is_empty() || self.ui_accent == "pink" {
                    self.ui_accent = "blue".to_string();
                }
                self.settings_version = 5;
            }
            if self.settings_version < 6 {
                // 2026-12-23：2027 新岁特别版：打开新岁元素时，旧预设默认（空/蓝/樱粉/玫红）
                // 统一迁到「新岁红」，保证老配置升级后也是朱红主题；用户自定义 #RRGGBB 与其他预设保持不动。
                if self.titlebar_newyear && (self.ui_accent.is_empty() || self.ui_accent == "blue" || self.ui_accent == "pink" || self.ui_accent == "rose") {
                    self.ui_accent = "festive".to_string();
                }
                // 2026-12-24：猫耳朵默认关闭（旧版默认开启会残留 true）
                self.titlebar_cat_ears = false;
                self.settings_version = 6;
            }
        }

        /// 背景路径；失效时在同目录按名称相似度自愈（C++ resolveBackgroundPath）。
        pub fn resolve_background_path(&mut self) -> String {
            let current = self.background_image_path.clone();
            if current.is_empty() {
                return current;
            }
            if Path::new(&current).exists() {
                return current;
            }
            let Some(parent) = Path::new(&current).parent() else {
                return current;
            };
            let Some(file_name) = Path::new(&current).file_name().and_then(|n| n.to_str()) else {
                return current;
            };
            let mut best: Option<(f64, String)> = None;
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let Some(candidate) = entry.file_name().to_str().map(str::to_string) else {
                        continue;
                    };
                    let score = similarity(file_name, &candidate);
                    if score > 0.5 && best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                        best = Some((score, parent.join(&candidate).to_string_lossy().into_owned()));
                    }
                }
            }
            if let Some((_, healed)) = best {
                self.background_image_path = healed.clone();
                return healed;
            }
            current
        }

        pub fn background_missing(&self) -> bool {
            !self.background_image_path.is_empty() && !Path::new(&self.background_image_path).exists()
        }

        /// 基于最长公共子序列的名称相似度（0~1）。
        pub fn similarity(a: &str, b: &str) -> f64 {
            similarity(a, b)
        }
    }

    fn similarity(a: &str, b: &str) -> f64 {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        if a.is_empty() || b.is_empty() {
            return 0.0;
        }
        // LCS 长度（O(min(n,m)*max(n,m))，路径名场景足够）
        let mut prev = vec![0usize; b.len() + 1];
        let mut curr = vec![0usize; b.len() + 1];
        for i in 1..=a.len() {
            for j in 1..=b.len() {
                curr[j] = if a[i - 1] == b[j - 1] {
                    prev[j - 1] + 1
                } else {
                    prev[j].max(curr[j - 1])
                };
            }
            std::mem::swap(&mut prev, &mut curr);
        }
        let lcs = prev[b.len()] as f64;
        2.0 * lcs / (a.len() + b.len()) as f64
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// 主题 / 字体要能落盘并读回。
        ///
        /// 回归：这两个字段以前压根不存在，主题和字体只活在 Slint 运行时属性里，
        /// 用户每次重启都要重设一遍。字段加进 `AppSettings` 后必须能往返序列化，
        /// 否则 `save()` 静默丢掉、`load()` 读回默认值，问题会以「设置没保存」
        /// 的形式重新出现。
        #[test]
        fn theme_and_font_roundtrip_through_json() {
            let mut settings = AppSettings::default();
            settings.theme = "dark".to_string();
            settings.ui_font = "yahei".to_string();

            let text = serde_json::to_string(&settings).expect("序列化失败");
            assert!(text.contains("\"theme\""), "theme 必须出现在 JSON 里：{text}");
            assert!(text.contains("\"uiFont\""), "uiFont 必须出现在 JSON 里：{text}");

            let back: AppSettings = serde_json::from_str(&text).expect("反序列化失败");
            assert_eq!(back.theme, "dark");
            assert_eq!(back.ui_font, "yahei");
        }

        /// 老配置没有 theme / uiFont 字段：必须用默认值补齐，不能整份配置读失败。
        #[test]
        fn legacy_settings_without_theme_still_loads() {
            let legacy = r#"{"settingsVersion": 4, "engineMtkBaud": 460800}"#;
            let settings: AppSettings = serde_json::from_str(legacy).expect("老配置必须能读");
            assert_eq!(settings.theme, "light", "缺省主题应为浅色");
            assert_eq!(settings.ui_font, "system", "缺省字体应为系统字体");
            assert_eq!(settings.engine_mtk_baud, 460800, "老字段不能被丢");
        }

        /// 迁移不能改动这两个新字段。
        #[test]
        fn migrate_keeps_theme_and_font() {
            let mut settings = AppSettings::default();
            settings.settings_version = 1;
            settings.theme = "dark".to_string();
            settings.ui_font = "mono".to_string();
            settings.migrate();
            assert_eq!(settings.theme, "dark");
            assert_eq!(settings.ui_font, "mono");
        }
    }
}
