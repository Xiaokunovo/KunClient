#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkFirmware — MTK 固件包发现、预检与深度刷机计划
//
//  移植自 MTK9400-Pro 的 app/v2/firmware.py（GPLv3）。支持：
//   · scatter.txt + 镜像目录（经典 .txt / v6 XML）；
//   · ZIP（含 ZIP64；没有 payload 时全量解压，有 payload 时只解 payload.bin）；
//   · OFP（复用 KunClient 的 OfpExtractor，MTK / 高通两种形态）；
//   · OTA payload.bin（复用 PayloadParser，选中分区再惰性解包）；
//   · 没有 scatter 时扫描目录里的 img / bin（仅预览，不自动写 GPT）。
//
//  sparse 镜像会在临时目录里展开成 raw，再交给 MtkWorker 写入。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkTypes.h"

#include <QString>
#include <QStringList>
#include <QVector>

#include <memory>

class QTemporaryDir;

namespace kc::mtk {

struct FirmwareItem {
    QString name;
    QString image;
    quint64 fileSize = 0;
    quint64 partitionSize = 0;
    quint64 start = 0;
    QString region;
    QString group = QStringLiteral("other");
    QString risk = QStringLiteral("low");
    bool selected = false;
    bool isDownload = true;
    bool sparse = false;
    bool converted = false;
    bool logical = false;
    bool pending = false;
    QString error;

    [[nodiscard]] QString display() const;
};

struct FirmwareCommand {
    QString action;  ///< "write" / "erase"
    QString name;
    QString file;
    quint64 size = 0;
    QString group;
    QString risk;
};

struct FirmwarePackage {
    QString directory;
    QString sourceKind = QStringLiteral("scatter");
    QString payloadSource;
    bool hasScatter = false;
    ScatterInfo scatter;
    QVector<FirmwareItem> items;
    QStringList errors;
    QStringList warnings;
    std::shared_ptr<QTemporaryDir> tempDir;

    static bool load(const QString& path, FirmwarePackage* package, QString* error);

    /// 把 payload 中选中的 pending 分区解包到临时目录。
    bool materialize(const QStringList& names, QString* error);

    void selectMode(const QString& mode);
    [[nodiscard]] QVector<FirmwareItem> selectedItems() const;
    [[nodiscard]] QVector<FirmwareCommand> plan(const QString& mode,
                                                bool eraseUserdata = true) const;
    bool preflight(QStringList* errors, QStringList* warnings) const;
    void cleanup();
};

} // namespace kc::mtk
