// swt::edl 可移植版 OplusVipSession（Qt-free）
#pragma once

#include "types.h"
#include "qtcompat.h"
#include "compatfs.h"

#include <string>

namespace swt::edl {

// Package discovery for the native OPPO VIP protocol implemented by FirehoseClient.
class OplusVipSession final {
public:
    static bool discoverPackage(const QString& directory, StorageType storage,
                                OplusVipPackage* package, std::string* error = nullptr,
                                bool recursive = true,
                                const QString& preferredProgrammerPath = {});
};

} // namespace swt::edl
