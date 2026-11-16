// swt::edl 可移植版 core types（Qt-free；std::string/std::vector 替代 QString/QByteArray）
// 与 Qt 版 `core/Types.h` 同语义：存储类型、会话状态、分区/设备/VIP 包描述、日志回调。
#pragma once

#include <string>
#include <vector>
#include <atomic>
#include <functional>
#include <cstdint>

#include "qtcompat.h"

namespace swt::edl {

enum class StorageType {
    Emmc,
    Ufs
};

inline std::string storageName(StorageType type)
{
    return type == StorageType::Ufs ? "ufs" : "emmc";
}

enum class SessionState {
    Disconnected,
    OpeningPort,
    SaharaHandshake,
    UploadingProgrammer,
    OplusVipVerification,
    WaitingForFirehose,
    Configuring,
    Ready,
    Reading,
    Writing,
    Erasing,
    Rebooting,
    Failed
};

inline const char* stateKey(SessionState state)
{
    switch (state) {
    case SessionState::Disconnected: return "disconnected";
    case SessionState::OpeningPort: return "openingPort";
    case SessionState::SaharaHandshake: return "saharaHandshake";
    case SessionState::UploadingProgrammer: return "uploadingProgrammer";
    case SessionState::OplusVipVerification: return "oplusVipVerification";
    case SessionState::WaitingForFirehose: return "waitingForFirehose";
    case SessionState::Configuring: return "configuring";
    case SessionState::Ready: return "ready";
    case SessionState::Reading: return "reading";
    case SessionState::Writing: return "writing";
    case SessionState::Erasing: return "erasing";
    case SessionState::Rebooting: return "rebooting";
    case SessionState::Failed: return "failed";
    }
    return "unknown";
}

struct PartitionInfo {
    std::string name;
    std::string typeGuid;
    std::string uniqueGuid;
    uint32_t lun = 0;
    uint64_t firstLba = 0;
    uint64_t lastLba = 0;
    uint64_t attributes = 0;

    [[nodiscard]] uint64_t sectorCount() const
    {
        return lastLba >= firstLba ? lastLba - firstLba + 1 : 0;
    }
};

struct DeviceInfo {
    std::string portName;
    std::string storage;
    std::string programmer;
    std::string serial;
    std::string hwid;
    std::string pkHash;
    std::string vipMode;
    std::string brand;
    std::string model;
    std::string msmId;
    std::string saharaVersion;
    std::string sblVersion;
    std::string storageProduct;
    std::string productName;
    std::string androidVersion;
    std::string systemVersion;
    std::string securityPatch;
    std::string buildFingerprint;
    uint64_t storageBytes = 0;
};

struct OplusVipPackage {
    bool enabled = false;
    QString packageDirectory;
    QString programmerPath;
    // Some OPPO packages contain the same Firehose payload signed by several
    // OEM roots (for example DevprgProgrammer1/2.melf).  Discovery keeps the
    // deterministic preferred file first and exposes the compatible siblings
    // so Sahara can fall through after an authentication NAK.
    std::vector<QString> programmerCandidates;
    QString digestPath;
    QString signaturePath;
};

using LogCallback = std::function<void(const std::string&)>;
using ProgressCallback = std::function<void(uint64_t, uint64_t)>;

} // namespace swt::edl
