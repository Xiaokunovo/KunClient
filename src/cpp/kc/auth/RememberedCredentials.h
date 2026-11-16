#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  RememberedCredentials — 「记住登录状态」= 记住密码并回填（2026-11-14）
//
//  用户口径：记住登录状态 ≠ 自动进主界面，= 登录框回填上次的【用户名 + 密码】，
//  省掉每次重输。免登（不弹登录窗）由「下次自动登录」勾单独负责。
//
//  🔴 存储口径（红线，勿放宽）：
//   · 密码**绝不明文落盘**。用 Windows DPAPI（CryptProtectData / CURRENT_USER）
//     加密后再 Base64，只有本机当前 Windows 账号能解密 —— 文件拷到别的机器、
//     别的账号都读不出。格式："KC2." + base64(DPAPI(JSON{username, password}))。
//   · 这是「浏览器记住密码」级别的便利，不是保险箱：能登录
//     本机 Windows 会话的人，回填后即可登录（看不到密码明文，但能过登录框）。
//     强度 = Windows 账号本身的登录保护（密码 / PIN / 生物）。
//   · C# 旧版把明文写进 login.dat 的时代（2026-10-09 审计）已经结束，
//     本模块是它的加密版继任者；任何要把密码写进普通 QSettings / login.dat
//     明文字段的改动都是回退，不是改进。
//
//  线程：纯函数对，调用点都是 UI 线程。
// ─────────────────────────────────────────────────────────────────────────────

#include <QString>

namespace kc::auth {

/// 读回保存的凭据。返回 false 时 *username / *password 不被修改；
/// 文件不存在 / 魔数不对 / 解密失败 / JSON 不对 → 顺手删除坏文件。
bool loadRememberedCredentials(QString* username, QString* password);

/// 记住：DPAPI 加密后写盘（QSaveFile 原子替换）。username 空 → 直接返回 false。
bool saveRememberedCredentials(const QString& username, const QString& password);

/// 不记住 / 登录方式没有密码 → 删除凭据文件。
void clearRememberedCredentials();

} // namespace kc::auth
