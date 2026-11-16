// swt::edl 可移植版 SystemVersionReader（Qt-free）
#pragma once

#include "types.h"
#include "qtcompat.h"

#include <functional>
#include <vector>
#include <unordered_map>
#include <string>

namespace swt::edl {

using PartitionByteReader =
    std::function<std::vector<uint8_t>(uint64_t offset, uint32_t length, std::string* error)>;

struct SystemVersionInfo {
    QString brand;
    QString marketName;
    QString model;
    QString device;
    QString project;
    QString platform;
    QString androidVersion;
    QString systemVersion;
    QString otaVersion;
    QString securityPatch;
    QString region;
    QString buildDate;
    QString fingerprint;
    QStringList fileSystems;
    std::unordered_map<std::string, QString> properties;

    [[nodiscard]] bool isEmpty() const { return properties.empty(); }
};

class SystemVersionReader final {
public:
    static bool readPhysical(const PartitionByteReader& reader, uint64_t partitionBytes,
                             SystemVersionInfo* result, std::string* error);
    static bool readSuper(const PartitionByteReader& superReader, uint64_t superBytes,
                          SystemVersionInfo* result, std::string* error,
                          const std::function<void(const QString&)>& status = {});
};

} // namespace swt::edl
