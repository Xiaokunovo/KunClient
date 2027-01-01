#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  XiaomiFlashScript —— 小米线刷脚本：动态发现 + 自动清除检测代码
//
//  背景（2026-12）：
//   · 小米官方线刷包根目录通常有多个 flash_all*.bat：
//       flash_all.bat                      全部清除（全刷）
//       flash_all_except_storage.bat       保留用户数据（清应用数据、留内置存储）
//       flash_all_except_data_storage.bat  保留所有数据
//       flash_all_lock.bat                 全部清除并回锁
//       flash_all_lock_crclist.bat         全部清除并回锁（crclist）
//     页面用「回锁 / 保数据」两个勾选项决定用哪一个（pickXiaomiFlashScript），
//     仍然只按目录里**实际存在**的脚本挑，不存在的档位不摆出来。
//
//   · 官方脚本里混着大量「检测代码」：机型校验（getvar product | findstr）、
//     防回滚校验（anti_version.txt / getvar anti）、crclist / sparsecrclist 校验写，
//     以及每条命令后面的 `|| @echo ... && exit /B 1`。
//     crclist / sparsecrclist 排在 erase boot 之后：降级 / 跨版本时一旦校验失败，
//     脚本直接退出 → boot 已被擦掉、系统没刷完 → 卡 Fastboot / 黑砖。
//     所以刷写前自动清洗：去掉全部检测 / 校验 / 失败中止代码，只保留刷写命令。
//
//   · 必须保留的：flash / erase / format / wipe 等写入命令，以及
//       set_active（切换槽位）、reboot（自动重启） —— 用户明确要求保留；
//       回锁脚本的 flashing lock / oem lock 也保留（不然「回锁」不生效）。
//     第三方包里 zstd 解压 super.img.zst、cd 切目录这类前置辅助命令一并保留。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>
#include <QStringList>
#include <QVector>

namespace kc::tools {

/// 线刷包里一个可选的刷写脚本（根目录下的 flash_all*.bat）。
struct XiaomiFlashScriptInfo {
    QString fileName;     ///< 实际文件名（保留原始大小写）
    QString title;        ///< 界面短名：全部清除 / 保留用户数据 / 全部清除并回锁 ...
    QString description;  ///< 一句话说明（提示 / 确认弹窗）
    bool wipesData = false;     ///< 会清除用户数据
    bool wipesStorage = false;  ///< 会清除内置存储
    bool locksBl = false;       ///< 会重新锁定 Bootloader
    bool known = false;         ///< 是否为已知的官方档位（false = 包里的其它 flash_all*.bat）
};

/// 扫描 romDir 根目录的 flash_all*.bat（大小写不敏感）。
/// 已知档位按固定顺序排前（flash_all → except_storage → except_data_storage → lock → lock_crclist），
/// 其它脚本按文件名排在后面；目录不存在或没有脚本时返回空。
QVector<XiaomiFlashScriptInfo> discoverXiaomiFlashScripts(const QString& romDir);

/// 按「回锁 / 保数据」勾选项从可用脚本里挑一个实际存在的脚本，返回 scripts 下标（找不到返回 -1）：
///   · relock=true                 → 优先 flash_all_lock.bat，其次 flash_all_lock_crclist.bat，
///                                   再其次任意回锁脚本（locksBl）；
///   · relock=false & keepData=true → 优先 flash_all_except_data_storage.bat（保留所有数据），
///                                   其次任意不清用户数据且不回锁的脚本；
///   · 都不勾                       → 优先 flash_all.bat，其次第一个非回锁脚本；
///                                   只剩回锁脚本时返回 -1（不擅自回锁）。
int pickXiaomiFlashScript(const QVector<XiaomiFlashScriptInfo>& scripts, bool relock, bool keepData);

/// 线刷包里是否存在回锁脚本 / 保留所有数据的脚本（决定「回锁」「保数据」勾选项是否可用）。
bool hasXiaomiLockScript(const QVector<XiaomiFlashScriptInfo>& scripts);
bool hasXiaomiKeepDataScript(const QVector<XiaomiFlashScriptInfo>& scripts);

/// 脚本字节解码：带 UTF-8 BOM → UTF-8，否则按系统 ANSI（中文 Windows = GBK）。
QString decodeXiaomiFlashScript(const QByteArray& raw);

/// 清洗结果（带统计，日志要告诉用户清了什么、留了什么）。
struct XiaomiSanitizeResult {
    QString text;              ///< 清洗后的脚本（CRLF，ASCII 头 + 保留命令）
    int totalLines = 0;        ///< 原始逻辑行数（已合并 ^ 续行）
    int keptCommands = 0;      ///< 保留的刷写命令（flash / erase / format / wipe / set_active / reboot / 锁）
    int keptAux = 0;           ///< 保留的前置辅助命令（zstd 解压 / cd）
    int droppedModelCheck = 0; ///< 清掉的机型 / 设备检测（getvar、findstr、oem device-info）
    int droppedAntiCheck = 0;  ///< 清掉的防回滚检测（anti_version / antirollback / %version%）
    int droppedCrcCheck = 0;   ///< 清掉的 crclist / sparsecrclist 校验写入
    int droppedGuards = 0;     ///< 从保留命令上剥掉的 `|| ... exit /B 1` 失败中止
    int droppedNoise = 0;      ///< 清掉的其它行（注释 / echo / setlocal / 未知命令 ...）
    QStringList removedChecks; ///< 被清掉的检测 / 校验行样例（日志展示，最多 8 条）

    /// 清掉的检测 / 校验总行数。
    int droppedChecks() const { return droppedModelCheck + droppedAntiCheck + droppedCrcCheck; }
};

/// 把官方 flash_all*.bat 清洗成「只保留刷写代码」的脚本：
///   · 保留：fastboot flash / erase / format / wipe / set_active / reboot /
///           flashing lock / oem lock，以及 zstd 解压 / cd；
///   · 去掉：getvar 机型校验、anti rollback 防回滚校验、findstr、
///           flash crclist / sparsecrclist 校验写、`|| @echo ... && exit /B 1` 失败中止、
///           注释 / echo / setlocal 等噪声；
///   · 容错：^ 续行合并、CRLF / LF、大小写不敏感。
XiaomiSanitizeResult sanitizeXiaomiFlashScript(const QString& content);

} // namespace kc::tools