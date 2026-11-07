#pragma once

#include <string>

// ─────────────────────────────────────────────────────────────────────────────
//  win_text —— UTF-8 ⇄ UTF-16 转换（窄/宽字符边界）
//
//  为什么单独一个文件：安装器有两个可执行目标，都要做路径转换，但只有安装器
//  需要 zstd（payload 解压）。把这个小模块独立出来，卸载器就不必链 libzstd.a
//  —— 否则「卸载器 400KB」会变成「卸载器 1.3MB」，纯属浪费。
//
//  🔴 全程 **不宽容**：非法 UTF-8 / 非法 UTF-16 一律转换失败（返回 false）。
//     装路径这种事宁可明确失败，也不能悄悄把 `C:\工具` 变成 `C:\???` 再在
//     某个目录下建出一堆问号文件。用 MB_ERR_INVALID_CHARS 而不是默认的替换字符。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::installer {

/// UTF-8 → UTF-16。失败（非法 UTF-8 / 超长）返回 false，*out 内容未定义。
bool utf8ToWide(const std::string& utf8, std::wstring* out);

/// UTF-16 → UTF-8。失败返回 false。
bool wideToUtf8(const std::wstring& wide, std::string* out);

} // namespace kc::installer
