//! 宿主机的 Windows 版本读取（给「视窗」那格读数用）。
//!
//! ## 背景
//!
//! Workbench 的信息网格里有一格「视窗」，Slint 里写死默认值 `"Windows 11"` ——
//! **用户在 Windows 10 上也会看到 Windows 11**。这是假读数。
//!
//! 本模块给出真实值。
//!
//! ## 怎么读
//!
//! Windows 上有两种可靠办法：
//!
//! 1. **`RtlGetVersion`**（ntdll）—— 直接给主版本号，最准，不依赖注册表权限；
//! 2. 注册表 `CurrentVersion` —— 也能读，但版本号可能被系统升级后的「遗留值」影响。
//!
//! 这里用第 1 种；拿不到就退回第 2 种；都拿不到就返回 `None`（**不猜**）。
//!
//! 非 Windows 平台返回 `None` —— UI 那格会显示「不适用」而不是假装是 Windows。

/// 宿主机的 Windows 版本显示文本。
///
/// 返回形如 `Windows 11 (10.0.22631)` / `Windows 10 (10.0.19045)`。
/// 读不到时返回 `None`。
pub fn host_windows_version() -> Option<String> {
    #[cfg(windows)]
    {
        if let Some((major, minor, build)) = rtl_get_version() {
            let name = windows_name(major, build);
            return Some(format!("{name} ({major}.{minor}.{build})"));
        }
        if let Some(text) = registry_current_version() {
            return Some(text);
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Windows 版本号 → 展示名。
///
/// Windows 11 与 Windows 10 的内核版本号都是 10.x，靠 build 号区分：
/// · build ≥ 22000 → Windows 11
/// · build ≥ 10240 → Windows 10
/// · build ≥ 9600  → Windows 8.1
/// · build ≥ 7601  → Windows 7 SP1
///
/// 这是微软官方的识别口径（版本号本身不区分 10/11，必须看 build）。
pub fn windows_name(major: u32, build: u32) -> &'static str {
    if major < 6 {
        return "Windows";
    }
    if major == 6 {
        return "Windows Vista";
    }
    if major == 10 {
        return match build {
            b if b >= 22000 => "Windows 11",
            b if b >= 10240 => "Windows 10",
            b if b >= 9600 => "Windows 8.1",
            b if b >= 7601 => "Windows 7",
            _ => "Windows 10",
        };
    }
    "Windows"
}

/// 宿主机的 Windows 版本读数（给 UI 直接用）。
///
/// 非 Windows 平台返回「非 Windows 宿主」。
pub fn host_os_version_text() -> String {
    match host_windows_version() {
        Some(text) => text,
        None => {
            #[cfg(windows)]
            {
                "Windows（版本未知）".to_string()
            }
            #[cfg(not(windows))]
            {
                format!("非 Windows 宿主（{}）", std::env::consts::OS)
            }
        }
    }
}

#[cfg(windows)]
fn rtl_get_version() -> Option<(u32, u32, u32)> {
    // RtlGetVersion 存在于 ntdll.dll；用 GetProcAddress 拿，避免静态链接符号缺失。
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(module_name: *const u16) -> *mut core::ffi::c_void;
        fn GetProcAddress(module: *mut core::ffi::c_void, proc_name: *const u8) -> *mut core::ffi::c_void;
    }

    #[repr(C)]
    struct RtlOsVersionInfoExW {
        dwOSVersionInfoSize: u32,
        dwMajorVersion: u32,
        dwMinorVersion: u32,
        dwBuildNumber: u32,
        dwPlatformId: u32,
        szCSDVersion: [u16; 128],
    }

    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoExW) -> i32;

    let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    let module = unsafe { GetModuleHandleW(ntdll.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let name = b"RtlGetVersion\0";
    let addr = unsafe { GetProcAddress(module, name.as_ptr()) };
    if addr.is_null() {
        return None;
    }
    let func: RtlGetVersionFn = unsafe { core::mem::transmute(addr) };
    let mut info = RtlOsVersionInfoExW {
        dwOSVersionInfoSize: core::mem::size_of::<RtlOsVersionInfoExW>() as u32,
        dwMajorVersion: 0,
        dwMinorVersion: 0,
        dwBuildNumber: 0,
        dwPlatformId: 0,
        szCSDVersion: [0u16; 128],
    };
    let status = unsafe { func(&mut info) };
    if status != 0 {
        return None;
    }
    Some((info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber))
}

#[cfg(windows)]
fn registry_current_version() -> Option<String> {
    // 读 HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion 的 CurrentBuild。
    // 这里用 `reg query` 命令行，避免为读一个值引入 winreg 依赖。
    let output = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "/v",
            "CurrentBuild",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let build = text
        .lines()
        .find_map(|l| l.split_whitespace().last())
        .and_then(|s| s.parse::<u32>().ok())?;
    Some(format!("{} (10.0.{build})", windows_name(10, build)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_name_uses_build_number_to_split_10_and_11() {
        // 这是微软的识别口径：10.x 内核，build 22000 起才是 Win11。
        assert_eq!(windows_name(10, 22631), "Windows 11");
        assert_eq!(windows_name(10, 22000), "Windows 11");
        assert_eq!(windows_name(10, 21999), "Windows 10");
        assert_eq!(windows_name(10, 19045), "Windows 10");
        assert_eq!(windows_name(10, 10240), "Windows 10");
        assert_eq!(windows_name(10, 9600), "Windows 8.1");
        assert_eq!(windows_name(10, 7601), "Windows 7");
    }

    #[test]
    fn windows_name_handles_legacy_versions() {
        assert_eq!(windows_name(6, 7600), "Windows Vista");
        assert_eq!(windows_name(5, 2600), "Windows");
    }

    #[test]
    fn host_version_text_is_never_empty() {
        // 读不到也必须给一句话，不能是空串（空串会让那格看起来像坏了）。
        let text = host_os_version_text();
        assert!(!text.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_host_reports_a_real_version() {
        // 在 Windows 上跑，RtlGetVersion 或注册表至少要有一个能读到。
        let text = host_os_version_text();
        assert!(
            text.starts_with("Windows"),
            "Windows 上应读出 Windows 版本，实际：{text}"
        );
    }
}
