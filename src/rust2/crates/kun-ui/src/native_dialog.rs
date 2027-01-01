//! Windows 原生文件/文件夹对话框（直接调 `comdlg32` / `shell32`）。
//!
//! ## 为什么不用 PowerShell + WinForms
//!
//! 旧实现是 `powershell.exe -STA -Command "...New-Object OpenFileDialog..."`。
//! 实测各环节耗时（本机，冷启动）：
//!
//! | 环节 | 耗时 |
//! |---|---|
//! | `powershell.exe -NoProfile -Command exit` | **1274 ms** |
//! | + `Add-Type WinForms` | 1784 ms |
//! | + 创建 OpenFileDialog | 1909 ms |
//!
//! 也就是说用户点一下要**等将近 2 秒**才看到窗口 —— 就是「弹出速度好慢」。
//! 而且 PowerShell 还带来两份额外风险：执行策略、编码、`-WindowStyle` 误伤。
//!
//! 直接调 `GetOpenFileNameW` / `SHBrowseForFolderW` 是**同一个**系统对话框
//! （WinForms 的 OpenFileDialog 内部也是它），但没有进程启动和 .NET 冷启动，
//! 实测降到 **几十毫秒**。
//!
//! ## 线程要求
//!
//! 这两个 API 都是**模态**的，会自己跑消息循环。可以在后台线程调用
//! （`GetOpenFileNameW` 从任何线程都能用，它会创建自己的窗口）。

#![cfg(target_os = "windows")]

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

// ── Win32 绑定（只声明用得到的部分，不引额外 crate）────────────────────────

#[repr(C)]
#[derive(Clone, Copy)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: isize,
    h_instance: isize,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *const u16,
    n_max_cust_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *const u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    lpstr_custom_data: *const u16,
    lpfn_hook: isize,
    lp_template_name: *const u16,
    pv_reserved: isize,
    dw_reserved: u32,
    flags_ex: u32,
}

#[repr(C)]
struct BrowseInfoW {
    hwnd_owner: isize,
    pidl_root: isize,
    psz_display_name: *mut u16,
    lpsz_title: *const u16,
    ul_flags: u32,
    lpfn: isize,
    l_param: isize,
    i_image: i32,
}

#[repr(C)]
struct ItemIdList {
    cb: u16,
}

/// `CHOOSECOLORW`（comdlg32 的系统取色器）。
#[repr(C)]
struct ChooseColorW {
    l_struct_size: u32,
    hwnd_owner: isize,
    h_instance: isize,
    rgb_result: u32,
    lp_cust_colors: *mut u32,
    flags: u32,
    l_cust_data: isize,
    lpfn_hook: isize,
    lp_template_name: *const u16,
}

const OFN_READONLY: u32 = 0x0000_0001;
const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_ALLOWMULTISELECT: u32 = 0x0000_0200;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_EXPLORER: u32 = 0x0008_0000;
/// 不把本次选择写进资源管理器的「最近使用」，下次打开就不会被 MRU 预填。
const OFN_DONTADDTORECENT: u32 = 0x0200_0000;
const OFN_ENABLESIZING: u32 = 0x0080_0000;

const CC_RGBINIT: u32 = 0x0000_0001;
const CC_FULLOPEN: u32 = 0x0000_0002;

const BIF_RETURNONLYFSDIRS: u32 = 0x0000_0001;
const BIF_NEWDIALOGSTYLE: u32 = 0x0000_0040;
const BIF_EDITBOX: u32 = 0x0000_0010;

#[link(name = "comdlg32")]
unsafe extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    fn GetSaveFileNameW(ofn: *mut OpenFileNameW) -> i32;
    fn ChooseColorW(cc: *mut ChooseColorW) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHBrowseForFolderW(bi: *mut BrowseInfoW) -> isize;
    fn SHGetPathFromIDListW(pidl: isize, psz_path: *mut u16) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoTaskMemFree(p: *mut core::ffi::c_void);
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}

/// 转成以 `\0` 结尾的 UTF-16。
fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// 双 `\0` 结尾（`lpstrFilter` 的格式要求）。
fn wide_double(s: &[(&str, &str)]) -> Vec<u16> {
    let mut v = Vec::new();
    for (label, pattern) in s {
        v.extend(label.encode_utf16());
        v.push(0);
        v.extend(pattern.encode_utf16());
        v.push(0);
    }
    v.push(0); // 整个过滤器以额外一个 \0 收尾
    v
}

/// 弹「打开文件」对话框。取消返回空 Vec。
///
/// `filters` 是 `(显示名, 通配符)` 列表，例如
/// `&[("引导文件", "*.elf;*.melf;*.mbn;*.bin"), ("所有文件", "*.*")]`。
/// `multi` 为真时允许 Ctrl/Shift 多选。
pub fn pick_files(
    title: &str,
    filters: &[(&str, &str)],
    multi: bool,
    initial_dir: &str,
) -> Vec<PathBuf> {
    // 多选时返回的是「目录\0文件1\0文件2\0\0」；单选时只有一个完整路径。
    // 缓冲给足：64 KiB 足够几千个文件同时选。
    let mut buf = vec![0u16; 32 * 1024];

    let w_title = wide(title);
    let w_filter = wide_double(filters);
    let w_initial = if initial_dir.is_empty() {
        None
    } else if std::path::Path::new(initial_dir).is_dir() {
        Some(wide(initial_dir))
    } else {
        None
    };

    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: 0,
        h_instance: unsafe { GetModuleHandleW(std::ptr::null()) },
        lpstr_filter: w_filter.as_ptr(),
        lpstr_custom_filter: std::ptr::null(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: buf.as_mut_ptr(),
        n_max_file: buf.len() as u32,
        lpstr_file_title: std::ptr::null(),
        n_max_file_title: 0,
        lpstr_initial_dir: w_initial.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
        lpstr_title: w_title.as_ptr(),
        // NOCHANGEDIR：不改进程当前目录（否则会让相对路径的工具调用错位）
        // DONTADDTORECENT：不写资源管理器最近记录，避免下次被 MRU 预填上次文件
        flags: OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_DONTADDTORECENT
            | OFN_ENABLESIZING
            | if multi { OFN_ALLOWMULTISELECT } else { 0 },
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: std::ptr::null(),
        lpstr_custom_data: std::ptr::null(),
        lpfn_hook: 0,
        lp_template_name: std::ptr::null(),
        pv_reserved: 0,
        dw_reserved: 0,
        flags_ex: 0,
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return Vec::new(); // 用户取消
    }
    parse_multi_sel(&buf)
}

/// 弹「保存文件」对话框（`GetSaveFileNameW`）。取消返回 None。
///
/// `default_name` 预填文件名（如 `ocdt_19065_8mb.img`），`def_ext` 是用户没写扩展名时补的后缀。
pub fn save_file(
    title: &str,
    filters: &[(&str, &str)],
    default_name: &str,
    def_ext: &str,
    initial_dir: &str,
) -> Option<PathBuf> {
    let mut buf = vec![0u16; 4096];
    for (i, c) in default_name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }

    let w_title = wide(title);
    let w_filter = wide_double(filters);
    let w_ext = wide(def_ext);
    let w_initial = if initial_dir.is_empty() {
        None
    } else if std::path::Path::new(initial_dir).is_dir() {
        Some(wide(initial_dir))
    } else {
        None
    };

    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: 0,
        h_instance: unsafe { GetModuleHandleW(std::ptr::null()) },
        lpstr_filter: w_filter.as_ptr(),
        lpstr_custom_filter: std::ptr::null(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: buf.as_mut_ptr(),
        n_max_file: buf.len() as u32,
        lpstr_file_title: std::ptr::null(),
        n_max_file_title: 0,
        lpstr_initial_dir: w_initial.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
        lpstr_title: w_title.as_ptr(),
        flags: OFN_EXPLORER
            | OFN_OVERWRITEPROMPT
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_DONTADDTORECENT
            | OFN_ENABLESIZING,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: w_ext.as_ptr(),
        lpstr_custom_data: std::ptr::null(),
        lpfn_hook: 0,
        lp_template_name: std::ptr::null(),
        pv_reserved: 0,
        dw_reserved: 0,
        flags_ex: 0,
    };

    let ok = unsafe { GetSaveFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if end == 0 {
        return None;
    }
    let s = OsString::from_wide(&buf[..end]);
    Some(PathBuf::from(s))
}

/// 解析 `GetOpenFileNameW` 写回的缓冲。
///
/// - 单选：一个完整路径，`\0` 结尾。
/// - 多选：`目录\0名1\0名2\0\0`。
fn parse_multi_sel(buf: &[u16]) -> Vec<PathBuf> {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
    if end == 0 {
        return Vec::new();
    }
    let first = String::from_utf16_lossy(&buf[..end]);

    // 后面还有非空字符串 = 多选，first 是目录。
    let mut parts: Vec<String> = Vec::new();
    let mut i = end + 1;
    while i < buf.len() {
        let Some(rel_end) = buf[i..].iter().position(|&c| c == 0) else { break };
        if rel_end == 0 {
            break; // 双 \0 结束
        }
        parts.push(String::from_utf16_lossy(&buf[i..i + rel_end]));
        i += rel_end + 1;
    }

    if parts.is_empty() {
        // 单选
        vec![PathBuf::from(first)]
    } else {
        let dir = PathBuf::from(first);
        parts.into_iter().map(|p| dir.join(p)).collect()
    }
}

/// 弹「选择文件夹」对话框。取消返回 None。
pub fn pick_folder(title: &str, initial_dir: &str) -> Option<PathBuf> {
    let w_title = wide(title);
    // SHBrowseForFolderW 没有 initial-dir 参数（要回调才能设），这里不传。
    let _ = initial_dir;

    let mut bi = BrowseInfoW {
        hwnd_owner: 0,
        pidl_root: 0,
        psz_display_name: std::ptr::null_mut(),
        lpsz_title: w_title.as_ptr(),
        ul_flags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        lpfn: 0,
        l_param: 0,
        i_image: 0,
    };

    let pidl = unsafe { SHBrowseForFolderW(&mut bi) };
    if pidl == 0 {
        return None;
    }
    let mut path_buf = vec![0u16; 260]; // MAX_PATH
    let ok = unsafe { SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) };
    unsafe { CoTaskMemFree(pidl as *mut core::ffi::c_void) };
    if ok == 0 {
        return None;
    }
    let end = path_buf.iter().position(|&c| c == 0).unwrap_or(0);
    if end == 0 {
        return None;
    }
    let s = OsString::from_wide(&path_buf[..end]);
    Some(PathBuf::from(s))
}

/// 弹 Windows 原生取色器（`ChooseColorW`）。取消返回 None。
///
/// 设置 → 外观 → 主题色 → 自定义… 用它挑任意主题色。
/// 取色器是模态的，调用方应放在后台线程，选完再回 UI 线程改 Theme。
pub fn pick_color(initial: (u8, u8, u8)) -> Option<(u8, u8, u8)> {
    let (r, g, b) = initial;
    let mut custom = [0u32; 16];
    let mut cc = ChooseColorW {
        l_struct_size: std::mem::size_of::<ChooseColorW>() as u32,
        hwnd_owner: 0,
        h_instance: unsafe { GetModuleHandleW(std::ptr::null()) },
        rgb_result: rgb_to_colorref(r, g, b),
        lp_cust_colors: custom.as_mut_ptr(),
        flags: CC_RGBINIT | CC_FULLOPEN,
        l_cust_data: 0,
        lpfn_hook: 0,
        lp_template_name: std::ptr::null(),
    };
    let ok = unsafe { ChooseColorW(&mut cc) };
    if ok == 0 {
        return None;
    }
    Some(colorref_to_rgb(cc.rgb_result))
}

/// `COLORREF` 是 0x00BBGGRR（注意和 RGB 反过来）。
fn rgb_to_colorref(r: u8, g: u8, b: u8) -> u32 {
    (b as u32) << 16 | (g as u32) << 8 | r as u32
}

fn colorref_to_rgb(v: u32) -> (u8, u8, u8) {
    ((v & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, ((v >> 16) & 0xFF) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_single_selection() {
        let mut buf: Vec<u16> = r"C:\dir\file.elf".encode_utf16().collect();
        buf.push(0);
        assert_eq!(parse_multi_sel(&buf), vec![PathBuf::from(r"C:\dir\file.elf")]);
    }

    #[test]
    fn parse_multi_selection_joins_directory() {
        // 多选写回格式：目录\0名1\0名2\0\0
        let mut buf: Vec<u16> = Vec::new();
        for part in [r"C:\dir", "a.elf", "b.bin", ""] {
            buf.extend(part.encode_utf16());
            buf.push(0);
        }
        buf.push(0);
        let got = parse_multi_sel(&buf);
        assert_eq!(
            got,
            vec![PathBuf::from(r"C:\dir\a.elf"), PathBuf::from(r"C:\dir\b.bin")]
        );
    }

    #[test]
    fn parse_empty_returns_nothing() {
        assert!(parse_multi_sel(&[0]).is_empty());
        assert!(parse_multi_sel(&[]).is_empty());
    }

    #[test]
    fn filter_builder_double_terminates() {
        let v = wide_double(&[("A", "*.a"), ("B", "*.b")]);
        // 每对：label\0 pattern\0 ，最后再一个 \0
        assert_eq!(v.iter().filter(|&&c| c == 0).count(), 5);
        assert_eq!(v[v.len() - 1], 0);
        assert_eq!(v[v.len() - 2], 0);
    }

    #[test]
    fn wide_appends_nul() {
        let v = wide("abc");
        assert_eq!(v, vec![97, 98, 99, 0]);
    }

    #[test]
    fn colorref_roundtrip() {
        // COLORREF 是 BGR，测试防止把红蓝写反
        assert_eq!(rgb_to_colorref(0x12, 0x34, 0x56), 0x0056_3412);
        assert_eq!(colorref_to_rgb(0x0056_3412), (0x12, 0x34, 0x56));
    }
    /// 真实弹窗测速（默认忽略，需人工点一下）：
    ///   cargo test -p kun-ui --bin kun-ui probe_pick_speed -- --ignored --nocapture
    #[test]
    #[ignore = "会真的弹窗，需人工交互"]
    fn probe_pick_speed() {
        let start = std::time::Instant::now();
        let picked = pick_files("KunClient 原生对话框测速（点取消即可）", &[("所有文件", "*.*")], false, "");
        println!("pick_files 往返耗时：{:?}，选中 {} 个", start.elapsed(), picked.len());
    }
}