// swt::edl FlashXml —— rawprogram XML（program/patch）一键刷写（Qt-free）
#pragma once

#include "types.h"
#include "qtcompat.h"

#include <functional>
#include <string>

namespace swt::edl {

class FirehoseClient;

struct FlashXmlOptions
{
    bool allowProtected = false;   // true = 跳过保护分区过滤（用户已二次确认）
    uint16_t sectorSize = 4096;    // 当前存储介质的扇区大小（UFS=4096，eMMC=512）
    bool ufs = true;               // true = UFS（LUN 0..5，bootable=1）；false = eMMC（LUN 0，bootable=0）
    std::function<void(const QString&)> log;              // 可空
    std::function<void(uint64_t done, uint64_t total)> progress;   // 可空；整体字节进度
    std::function<bool()> cancelled;                      // 可空；返回 1 表示取消
};

struct FlashXmlSummary
{
    int entries = 0;
    uint64_t totalBytes = 0;
    int patchesApplied = 0;
    int superEntries = 0;
};

// 在已握手（configure / VIP 初始化）过的 Firehose 会话上执行 rawprogram XML 刷写：
// 1) 解析 XML（含 NUM_DISK_SECTORS 动态表达式与超分区 META）
// 2) 保护分区策略：未授权保护时跳过受保护项并记录
// 3) program 每个镜像（raw / sparse / Android sparse / 动态 super）
// 4) 应用 sibling patchN.xml（filename="DISK" 的 GPT DISK patch）
// 5) 切换可启动 LUN（UFS=1 / eMMC=0）
// 失败时返回 false 且 error 非空；日志经 options.log 输出。
bool flashXml(FirehoseClient& firehose, const QStringList& xmlPaths,
              const FlashXmlOptions& options, FlashXmlSummary* summary,
              std::string* error);

} // namespace swt::edl
