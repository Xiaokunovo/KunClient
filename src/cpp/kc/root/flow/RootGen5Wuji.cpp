#include "kc/root/RootFlow.h"

#include "kc/root/RootEdlSession.h"
#include "kc/root/Y700Resources.h"
#include "kc/root/flow/GptSlot.h"
#include "kc/root/flow/RootAndroid.h"
#include "kc/root/flow/Y700DeviceCheck.h"
#include "kc/root/img/LkmPatcher.h"

#include <QCryptographicHash>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QPair>
#include <QXmlStreamReader>

#include <algorithm>
#include <cstring>
#include <memory>

namespace kc::root {

namespace {

constexpr qint64 kMaxPreliminarySectors = 65536; ///< 预检回读预算：Count ∈ [1, 65536]
constexpr int kProgressFloor = 0;

bool failWith(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

QString sha256Hex(const QByteArray& data)
{
    return QString::fromLatin1(QCryptographicHash::hash(data, QCryptographicHash::Sha256).toHex());
}

bool readWholeFile(const QString& path, QByteArray* out, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return failWith(error, QStringLiteral("读取会话文件失败：%1").arg(path));
    }
    *out = file.readAll();
    if (file.error() != QFileDevice::NoError) {
        return failWith(error, QStringLiteral("读取会话文件失败：%1").arg(path));
    }
    return true;
}

bool writeWholeFile(const QString& path, const QByteArray& data, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        return failWith(error, QStringLiteral("写入会话文件失败：%1").arg(path));
    }
    if (file.write(data) != data.size()) {
        return failWith(error, QStringLiteral("写入会话文件不完整：%1").arg(path));
    }
    return true;
}

bool writeJsonFile(const QString& path, const QJsonObject& object, QString* error)
{
    return writeWholeFile(path,
                          QJsonDocument(object).toJson(QJsonDocument::Indented), error);
}

QString normalizeSlotHint(const QString& hint)
{
    QString slot = hint.trimmed().toLower();
    if (slot.startsWith(QLatin1Char('_'))) slot = slot.mid(1);
    if (slot == QStringLiteral("a") || slot == QStringLiteral("b")) return slot;
    return {};
}

/// 五代/无极多镜像引导清单（由 qsahara_device_programmer.xml 解析）。
struct SaharaProgrammerEntry {
    quint32 imageId = 0;
    QString fileName; ///< 纯文件名（image_path）
};

const QVector<quint32>& saharaImageIds()
{
    static const QVector<quint32> ids = { 36, 37, 21, 60, 59, 61, 13, 38 };
    return ids;
}

const QStringList& wujiSaharaFileOrder()
{
    static const QStringList order = {
        QStringLiteral("multi_image_qti.mbn"),  QStringLiteral("multi_image.mbn"),
        QStringLiteral("xbl_sc.elf"),           QStringLiteral("signed_firmware_soc_view.elf"),
        QStringLiteral("sequencer_ram.elf"),    QStringLiteral("tme_config.elf"),
        QStringLiteral("prog_firehose_ddr.elf"), QStringLiteral("xbl_config_devprg.elf"),
    };
    return order;
}

/// 解析 qsahara_device_programmer.xml。
/// 五代：恰好 8 条、image_id 顺序固定、image_path 必须是纯文件名；
/// 无极：额外要求 image_path 顺序固定与 chipset == "kaanapali"（原工具口径）。
bool parseSaharaProgrammer(const QByteArray& xml, bool wuji,
                           QVector<SaharaProgrammerEntry>* out, QString* error)
{
    out->clear();
    QString chipset;
    QVector<SaharaProgrammerEntry> entries;

    QXmlStreamReader reader(xml);
    while (!reader.atEnd()) {
        const QXmlStreamReader::TokenType token = reader.readNext();
        if (token == QXmlStreamReader::StartElement) {
            const QString name = reader.name().toString();
            if (name == QStringLiteral("chipset") && chipset.isEmpty()) {
                chipset = reader.readElementText().trimmed();
            } else if (name == QStringLiteral("image")) {
                const QXmlStreamAttributes attributes = reader.attributes();
                const QString idText = attributes.value(QStringLiteral("image_id")).toString();
                const QString pathText = attributes.value(QStringLiteral("image_path")).toString();
                bool idOk = false;
                const quint32 imageId = idText.toUInt(&idOk);
                if (!idOk) return failWith(error, QStringLiteral("引导路径异常。"));
                if (pathText.isEmpty() || pathText != QFileInfo(pathText).fileName()
                    || pathText.contains(QLatin1Char('/')) || pathText.contains(QLatin1Char('\\'))
                    || pathText.contains(QLatin1Char(':')) || pathText == QStringLiteral(".")
                    || pathText == QStringLiteral("..")) {
                    return failWith(error, QStringLiteral("引导路径异常。"));
                }
                entries.push_back({ imageId, pathText });
            }
        }
    }
    if (reader.hasError()) {
        return failWith(error, wuji ? QStringLiteral("无极多镜像引导清单不符。")
                                    : QStringLiteral("五代多镜像引导清单不符。"));
    }

    const QString mismatch =
        wuji ? QStringLiteral("无极多镜像引导清单不符。")
             : QStringLiteral("五代多镜像引导清单不符。");
    if (entries.size() != saharaImageIds().size()) return failWith(error, mismatch);
    for (qsizetype index = 0; index < entries.size(); ++index) {
        if (entries.at(index).imageId != saharaImageIds().at(index)) {
            return failWith(error, mismatch);
        }
    }
    if (wuji) {
        for (qsizetype index = 0; index < entries.size(); ++index) {
            if (entries.at(index).fileName != wujiSaharaFileOrder().at(index)
                || chipset != QStringLiteral("kaanapali")) {
                return failWith(error, mismatch);
            }
        }
    }
    *out = entries;
    return true;
}

} // namespace

// ─────────────────────────────────────────────────────────────────────────────
//  RootFlowRunner —— 五代 / 无极执行器（一次只跑一代）
//
//  两代共享同一套「读 GPT → 校验布局 → 判定槽位 → 只读预检 → 生成镜像 →
//  GPT 复核 → 写 + 整分区回读 → 切槽 → 写 init_boot → misc 清标记 → 重启 →
//  等 Android → 装管理器」骨架；差异集中在生成/写入集合与少量文案。
// ─────────────────────────────────────────────────────────────────────────────

class RootFlowRunner {
public:
    RootFlowRunner(RootContext& ctx, bool wuji);

    bool run(QString* error);

private:
    // ── 各阶段 ──
    bool prepareResources();
    bool connectLoader();
    bool readLayout();
    bool detectSlots();
    bool readPreliminary();
    bool buildImages();
    bool writeImages();
    bool finishAndInstall();

    // ── 工具 ──
    bool fail(const QString& message);
    bool failFrom(const QString& fallback);
    bool checkCancelled();
    void report(int value);
    void status(const QString& text);
    void log(const QString& text);
    void logAlways(const QString& text);

    [[nodiscard]] bool isWuji() const { return m_wuji; }
    [[nodiscard]] QString prefix() const { return m_wuji ? m_wujiText : m_gen5Text; }
    [[nodiscard]] QString modelName() const { return m_wuji ? QStringLiteral("TB324ZC")
                                                            : QStringLiteral("TB323FU"); }
    [[nodiscard]] QString artifact(const QString& name) const;
    [[nodiscard]] const swt::edl::PartitionInfo* requirePartition(const QString& name);
    [[nodiscard]] const swt::edl::PartitionInfo* optionalPartition(const QString& name) const;

    QString resolveResource(const QString& relativePath, const QString& message, QString* detail);
    bool resolveManagerAssets();
    bool buildSaharaImages(const QString& version,
                           QVector<QPair<quint32, QString>>* images, QString* error);

    bool readPartitionData(const swt::edl::PartitionInfo& partition, const QString& artifactName,
                           QByteArray* out);
    bool writePartitionImage(const swt::edl::PartitionInfo& partition, const QString& filePath,
                             const QString& expectedSha, const QString& tag, bool checkExpected);
    bool verifyGeneratedHash(const QString& filePath, const QString& expectedSha,
                             const QString& message);
    bool ensureGeneratedLength(const QString& filePath, const swt::edl::PartitionInfo& partition,
                               const QString& message);

    bool writeLayoutJson();
    bool writeBuildJson();

    // ── 状态 ──
    RootContext& m_ctx;
    RootResult* m_result = nullptr;
    QString* m_error = nullptr;
    const bool m_wuji;
    int m_progress = kProgressFloor;
    bool m_writesStarted = false;

    QString m_stage;
    QString m_gen5Text;
    QString m_wujiText;

    QString m_efispPath;
    QString m_ablPath;
    QString m_initLoaderPath;
    QString m_modulePath;
    QString m_apkPath;
    QString m_loaderVersion;
    QHash<QString, QVector<QPair<quint32, QString>>> m_loaderImages; ///< 版本 → 8 条引导镜像

    std::unique_ptr<GptSlot> m_slot;
    QString m_currentSlot;
    QString m_targetSlot;
    QStringList m_targets;
    bool m_needsOtherSlot = false;

    QHash<QString, QByteArray> m_sourceImages; ///< init_boot_<槽> → 现场回读字节
    QHash<QString, QString> m_sourceHashes;    ///< 分区名 → 现场回读 SHA256
    QHash<QString, QString> m_mapInit;         ///< 槽 → 生成镜像路径
    QHash<QString, QString> m_mapRawHash;      ///< 槽 → 原始 init_boot SHA256
    QHash<QString, QString> m_generated;       ///< 生成镜像路径 → SHA256
};

RootFlowRunner::RootFlowRunner(RootContext& ctx, bool wuji)
    : m_ctx(ctx)
    , m_result(ctx.result)
    , m_wuji(wuji)
    , m_stage(ctx.stageDir)
    , m_gen5Text(QStringLiteral("五代"))
    , m_wujiText(QStringLiteral("无极"))
{
}

bool RootFlowRunner::fail(const QString& message)
{
    if (m_error) *m_error = message;
    if (m_result) m_result->error = message;
    logAlways(QStringLiteral("%1 Root 失败：%2").arg(prefix(), message));
    return false;
}

bool RootFlowRunner::failFrom(const QString& fallback)
{
    if (!m_error || m_error->isEmpty()) return fail(fallback);
    return fail(*m_error);
}

bool RootFlowRunner::checkCancelled()
{
    if (m_ctx.cancelled && m_ctx.cancelled->load(std::memory_order_relaxed)) {
        return fail(QStringLiteral("操作已取消，尚未开始写入。"));
    }
    return true;
}

void RootFlowRunner::report(int value)
{
    const int clamped = std::clamp(value, 0, 100);
    if (clamped <= m_progress) return;
    m_progress = clamped;
    if (m_ctx.callbacks.progress) m_ctx.callbacks.progress(clamped);
}

void RootFlowRunner::status(const QString& text)
{
    if (m_ctx.callbacks.status) m_ctx.callbacks.status(text);
}

void RootFlowRunner::log(const QString& text)
{
    if (m_ctx.callbacks.log) m_ctx.callbacks.log(text);
}

void RootFlowRunner::logAlways(const QString& text)
{
    if (m_ctx.callbacks.log) m_ctx.callbacks.log(text);
}

QString RootFlowRunner::artifact(const QString& name) const
{
    return QDir(m_stage).filePath(name);
}

const swt::edl::PartitionInfo* RootFlowRunner::optionalPartition(const QString& name) const
{
    if (!m_slot) return nullptr;
    return Y700DeviceCheck::uniquePartition(m_slot->snapshot().partitions, name);
}

const swt::edl::PartitionInfo* RootFlowRunner::requirePartition(const QString& name)
{
    const swt::edl::PartitionInfo* partition = optionalPartition(name);
    if (!partition) {
        fail(QStringLiteral("%1必需分区缺失或重复：%2").arg(prefix(), name));
        return nullptr;
    }
    return partition;
}

QString RootFlowRunner::resolveResource(const QString& relativePath, const QString& message,
                                        QString* detail)
{
    QString resolveError;
    const QString path = m_ctx.resources ? m_ctx.resources->resolve(relativePath, &resolveError)
                                         : QString();
    if (path.isEmpty()) {
        if (detail) *detail = resolveError;
        fail(message);
        return {};
    }
    return path;
}

// ── 1) 资源准备 ─────────────────────────────────────────────────────────────

bool RootFlowRunner::resolveManagerAssets()
{
    if (!m_ctx.resources || !m_ctx.resources->loaded()) {
        return fail(QStringLiteral("Root 资源尚未加载，无法开始%1流程。").arg(prefix()));
    }
    const RootManagerProfile& profile = m_ctx.profile;
    if (profile.kind != RootManagerKind::KernelSU && profile.kind != RootManagerKind::SukiSU) {
        return fail(isWuji()
                        ? QStringLiteral("无极目前支持配套 KernelSU / SukiSU LKM；APatch 尚未核验，"
                                         "未请求进入9008。")
                        : QStringLiteral("五代 android16-6.12 先提供 KernelSU 与 SukiSU LKM；APatch "
                                         "当前配套内核修补尚未核验，未进入9008。"));
    }

    const bool ksu = (profile.kind == RootManagerKind::KernelSU);
    const QString koName = ksu ? QStringLiteral("ksu-android16-6.12.ko")
                               : QStringLiteral("suki-android16-6.12.ko");
    const QString initRel = ksu ? QStringLiteral("dynamic-root/ksuinit")
                                : QStringLiteral("dynamic-root/sukiinit");
    const QString apkRel = ksu ? QStringLiteral("dynamic-root/ksu.apk")
                               : QStringLiteral("dynamic-root/suki.apk");

    const QString rootFolder = isWuji() ? QStringLiteral("wuji-root") : QStringLiteral("gen5-root");
    QString detail;
    m_modulePath = resolveResource(rootFolder + QLatin1Char('/') + koName,
                                   QStringLiteral("%1资源缺失或校验失败：%2").arg(prefix(), koName),
                                   &detail);
    if (m_modulePath.isEmpty()) {
        if (!detail.isEmpty()) log(QStringLiteral("资源明细：%1").arg(detail));
        return false;
    }
    m_initLoaderPath = resolveResource(
        initRel,
        QStringLiteral("Root 配套文件缺失或损坏：%1。请重新下载或导入配套资源。").arg(initRel),
        &detail);
    if (m_initLoaderPath.isEmpty()) {
        if (!detail.isEmpty()) log(QStringLiteral("资源明细：%1").arg(detail));
        return false;
    }
    m_apkPath = resolveResource(
        apkRel,
        QStringLiteral("Root 配套文件缺失或损坏：%1。请重新下载或导入配套资源。").arg(apkRel),
        &detail);
    if (m_apkPath.isEmpty()) {
        if (!detail.isEmpty()) log(QStringLiteral("资源明细：%1").arg(detail));
        return false;
    }

    const QString efispRel =
        isWuji() ? QStringLiteral("wuji-root/efisp.efi") : QStringLiteral("gen5-root/efisp.efi");
    m_efispPath = resolveResource(
        efispRel, QStringLiteral("%1资源缺失或校验失败：efisp.efi").arg(prefix()), &detail);
    if (m_efispPath.isEmpty()) {
        if (!detail.isEmpty()) log(QStringLiteral("资源明细：%1").arg(detail));
        return false;
    }
    QByteArray efispData;
    if (!readWholeFile(m_efispPath, &efispData, m_error)) return false;
    QString structureError;
    if (!Y700DeviceCheck::validateEfispEfi(efispData, m_ctx.request.model, &structureError)) {
        return fail(structureError);
    }

    if (isWuji()) {
        m_ablPath = resolveResource(
            QStringLiteral("wuji-root/abl.img"),
            QStringLiteral("无极资源缺失或校验失败：abl.img"), &detail);
        if (m_ablPath.isEmpty()) {
            if (!detail.isEmpty()) log(QStringLiteral("资源明细：%1").arg(detail));
            return false;
        }
        QByteArray ablData;
        if (!readWholeFile(m_ablPath, &ablData, m_error)) return false;
        QString ablError;
        if (!Y700DeviceCheck::validateWujiAblImage(ablData, &ablError)) return fail(ablError);
    }

    // 与 RootWorker 预解析的 profile 交叉核对（不一致只记日志，以资源清单路径为准）；
    // 并补齐 profile 中缺失的路径，保证后面安装管理器时用的是本次已校验的资源。
    if (!profile.modulePath.isEmpty() && profile.modulePath != m_modulePath) {
        log(QStringLiteral("管理器内核模块路径与资源清单不同，使用清单路径：%1").arg(m_modulePath));
    }
    if (!profile.apkPath.isEmpty() && profile.apkPath != m_apkPath) {
        log(QStringLiteral("管理器 APK 路径与资源清单不同，使用清单路径：%1").arg(m_apkPath));
    }
    m_ctx.profile.modulePath = m_modulePath;
    m_ctx.profile.initLoaderPath = m_initLoaderPath;
    m_ctx.profile.apkPath = m_apkPath;
    return true;
}

bool RootFlowRunner::prepareResources()
{
    log(QStringLiteral("校验%1资源（efisp / LKM / 引导清单）…").arg(prefix()));
    if (!resolveManagerAssets()) return failFrom(QStringLiteral("资源校验失败。"));

    // 原工具在进入 9008 前就把两套（五代）/ 一套（无极）多镜像引导清单全部校验完；
    // 这里同样提前解析并缓存，缺文件/清单不符在任何写入前失败。
    const QStringList loaderVersions = isWuji()
                                           ? QStringList{ QString() }
                                           : QStringList{ QStringLiteral("2.0.11.043"),
                                                          QStringLiteral("2.0.02.083") };
    for (const QString& version : loaderVersions) {
        QVector<QPair<quint32, QString>> images;
        QString listError;
        if (!buildSaharaImages(version, &images, &listError)) {
            if (listError.isEmpty()) {
                return fail(QStringLiteral("%1多镜像引导清单不符。").arg(prefix()));
            }
            return fail(listError);
        }
        m_loaderImages.insert(version, images);
        log(QStringLiteral("%1引导清单已校验：%2（%3 个镜像）")
                .arg(prefix(), version.isEmpty() ? QStringLiteral("专用引导") : version)
                .arg(images.size()));
    }
    if (m_result) {
        m_result->model = m_ctx.request.model;
        m_result->managerLabel = m_ctx.profile.label;
        m_result->stageDir = m_stage;
    }
    report(4);
    return true;
}

// ── 2) 引导（Sahara 多镜像 + Firehose 会话）─────────────────────────────────

bool RootFlowRunner::buildSaharaImages(const QString& version,
                                       QVector<QPair<quint32, QString>>* images, QString* error)
{
    images->clear();
    const QString xmlRel =
        isWuji() ? QStringLiteral("wuji-root/qsahara_device_programmer.xml")
                 : QStringLiteral("gen5-root/%1/qsahara_device_programmer.xml").arg(version);
    QString detail;
    const QString xmlPath = m_ctx.resources->resolve(xmlRel, &detail);
    if (xmlPath.isEmpty()) {
        if (error) {
            *error = detail.isEmpty()
                         ? QStringLiteral("%1资源缺失或校验失败：%2").arg(prefix(), xmlRel)
                         : detail;
        }
        return false;
    }

    QByteArray xml;
    if (!readWholeFile(xmlPath, &xml, error)) return false;

    QVector<SaharaProgrammerEntry> entries;
    if (!parseSaharaProgrammer(xml, isWuji(), &entries, error)) return false;

    const QString folderRel = isWuji() ? QStringLiteral("wuji-root")
                                       : QStringLiteral("gen5-root/%1").arg(version);
    for (const SaharaProgrammerEntry& entry : entries) {
        const QString rel = folderRel + QLatin1Char('/') + entry.fileName;
        const QString path = m_ctx.resources->resolve(rel, &detail);
        if (path.isEmpty()) {
            if (error) {
                *error = detail.isEmpty()
                             ? QStringLiteral("%1资源缺失或校验失败：%2").arg(prefix(), entry.fileName)
                             : detail;
            }
            return false;
        }
        images->push_back({ entry.imageId, path });
    }
    return true;
}

bool RootFlowRunner::connectLoader()
{
    if (!m_ctx.session) {
        return fail(QStringLiteral("Root 上下文缺少 9008 会话，未发送引导。"));
    }

    const bool wuji = isWuji();
    if (wuji) {
        status(QStringLiteral("无极进入9008，准备专用引导…"));
    } else {
        status(QStringLiteral("五代进入9008，准备高版本引导…"));
    }

    QStringList loaderVersions;
    if (wuji) {
        loaderVersions = QStringList{ QString() };
    } else {
        loaderVersions = QStringList{ QStringLiteral("2.0.11.043"),
                                      QStringLiteral("2.0.02.083") };
    }

    QStringList attemptSummary;
    QString lastError;
    for (qsizetype index = 0; index < loaderVersions.size(); ++index) {
        if (!checkCancelled()) return false;
        const QString version = loaderVersions.at(index);
        const bool highVersion = (!wuji && index == 0);

        const QVector<QPair<quint32, QString>> images = m_loaderImages.value(version);

        if (!wuji) {
            status(QStringLiteral("发送五代多镜像引导：%1；尚未开始写入。").arg(version));
        } else {
            log(QStringLiteral("发送无极专用引导；尚未开始写入。"));
        }

        RootEdlSession::Config config;
        config.portName = m_ctx.request.portName;
        config.saharaImages = images;
        config.storage = swt::edl::StorageType::Ufs;

        swt::edl::DeviceInfo info;
        QString connectError;
        if (m_ctx.session->connect(config, &info, &connectError)) {
            m_loaderVersion = version;
            log(QStringLiteral("已建立 9008 Firehose 会话；端口：%1%2")
                    .arg(info.portName.isEmpty() ? m_ctx.request.portName : info.portName,
                         version.isEmpty() ? QString()
                                           : QStringLiteral("；五代引导版本：%1").arg(version)));
            if (wuji) {
                status(QStringLiteral("无极专用引导会话已确认，开始只读核验。"));
            } else {
                status(QStringLiteral("五代 Firehose 会话已确认；继续读取 GPT。"));
            }
            report(12);
            return true;
        }

        lastError = connectError;
        m_ctx.session->close();
        attemptSummary.append((version.isEmpty() ? QStringLiteral("引导") : version)
                              + QStringLiteral("：") + connectError);
        log(QStringLiteral("本次引导未确认：%1").arg(connectError));
        if (wuji) {
            return fail(QStringLiteral("无极引导握手未建立，尚未写入分区；此错误不等于端口被占用。")
                        + connectError);
        }
        if (highVersion) {
            log(QStringLiteral("高版本引导未建立可用会话；核对同一端口后尝试低版本。"));
        } else {
            log(QStringLiteral("两套引导均未建立可用会话。"));
        }
    }

    if (wuji) {
        return fail(QStringLiteral("无极引导握手未建立，尚未写入分区；此错误不等于端口被占用。")
                    + lastError);
    }
    return fail(QStringLiteral("五代引导均未确认，未开始任何分区写入：%1")
                    .arg(attemptSummary.join(QStringLiteral("；"))));
}

// ── 3) GPT 读取 + 布局校验 ──────────────────────────────────────────────────

bool RootFlowRunner::writeLayoutJson()
{
    if (!m_slot) return fail(QStringLiteral("尚未读取 GPT。"));
    QJsonObject root;
    root.insert(QStringLiteral("schema"), 1);
    root.insert(QStringLiteral("sector_size"), 4096);
    if (!isWuji()) root.insert(QStringLiteral("loader_version"), m_loaderVersion);
    QJsonArray partitions;
    for (const swt::edl::PartitionInfo& partition : m_slot->snapshot().partitions) {
        QJsonObject item;
        item.insert(QStringLiteral("name"), partition.name);
        item.insert(QStringLiteral("lun"), static_cast<int>(partition.lun));
        item.insert(QStringLiteral("start"), static_cast<double>(partition.firstLba));
        item.insert(QStringLiteral("sectors"), static_cast<double>(partition.sectorCount()));
        item.insert(QStringLiteral("attributes"), static_cast<double>(partition.attributes));
        partitions.append(item);
    }
    root.insert(QStringLiteral("partitions"), partitions);
    const QString name = isWuji() ? QStringLiteral("wuji-layout.json")
                                  : QStringLiteral("gen5-layout.json");
    if (!writeJsonFile(artifact(name), root, m_error)) return false;
    return true;
}

bool RootFlowRunner::readLayout()
{
    if (!m_ctx.session) return fail(QStringLiteral("Root 上下文缺少 9008 会话，未读取 GPT。"));
    m_slot = std::make_unique<GptSlot>(*m_ctx.session, m_stage,
                                       [this](const QString& line) { log(line); });
    if (!m_slot->readSnapshot(m_error)) return failFrom(QStringLiteral("读取 GPT 失败。"));
    report(20);

    if (!Y700DeviceCheck::requireModel(m_ctx.request.model, m_slot->snapshot(), m_error)) {
        return failFrom(QStringLiteral("%1 GPT 布局校验失败。").arg(prefix()));
    }
    if (!writeLayoutJson()) return false;
    report(25);
    log(QStringLiteral("%1 GPT 校验通过：%2 个分区（跨 %3 个 LUN）。")
            .arg(prefix())
            .arg(m_slot->snapshot().partitions.size())
            .arg(m_slot->snapshot().luns.size()));
    return true;
}

// ── 4) 槽位判定与目标槽 ─────────────────────────────────────────────────────

bool RootFlowRunner::detectSlots()
{
    if (!m_slot) return fail(QStringLiteral("尚未读取 GPT。"));

    // RootContext 未携带 ADB 事实；若 RootWorker/UI 预填了 result.currentSlot
    // （ro.boot.slot_suffix），这里做一次 ADB/GPT 槽位交叉校验。
    const QString adbSlotHint = m_result ? normalizeSlotHint(m_result->currentSlot) : QString();
    if (!adbSlotHint.isEmpty()) {
        m_slot->setExpectedCurrentSlot(
            adbSlotHint, QStringLiteral("%1 ADB 与 GPT 槽位不一致，未写入。").arg(prefix()));
    } else {
        log(QStringLiteral("未提供 ADB 槽位事实，以 GPT 活动槽为准（跳过 ADB/GPT 槽位交叉校验）。"));
    }
    if (!m_slot->determineCurrent(m_error)) return failFrom(QStringLiteral("判定活动槽失败。"));

    m_currentSlot = m_slot->currentSlot();
    m_targets = slotTargets(m_ctx.request.slotTarget);
    m_targetSlot = targetSlotForCurrent(m_ctx.request.slotTarget, m_currentSlot);
    m_needsOtherSlot = slotNeedsOtherSide(m_ctx.request.slotTarget, m_currentSlot);

    log(QStringLiteral("Root 目标槽位：%1；当前槽位：%2")
            .arg(slotUpper(m_targetSlot), slotUpper(m_currentSlot)));
    if (m_result) {
        m_result->currentSlot = m_currentSlot;
        m_result->writtenSlots = writtenSlotsText(m_ctx.request.slotTarget);
    }
    report(28);
    return true;
}

// ── 5) 只读预检 ─────────────────────────────────────────────────────────────

bool RootFlowRunner::readPartitionData(const swt::edl::PartitionInfo& partition,
                                       const QString& artifactName, QByteArray* out)
{
    const quint64 count = partition.sectorCount();
    if (count == 0 || count > static_cast<quint64>(kMaxPreliminarySectors)) {
        return fail(QStringLiteral("%1启动分区超过回读预算：%2").arg(prefix(), partition.name));
    }
    QString ioError;
    if (!m_ctx.session->readPartition(partition, out, &ioError)) {
        return fail(ioError.isEmpty()
                        ? QStringLiteral("%1回读失败：%2").arg(prefix(), partition.name)
                        : ioError);
    }
    const quint64 expectedBytes = count * kGptSectorBytes;
    if (static_cast<quint64>(out->size()) != expectedBytes) {
        return fail(QStringLiteral("%1回读长度不完整：%2").arg(prefix(), partition.name));
    }
    if (!artifactName.isEmpty()) {
        if (!writeWholeFile(artifact(artifactName), *out, nullptr)) {
            log(QStringLiteral("写入排障文件失败：%1").arg(artifactName));
        }
    }
    return true;
}

bool RootFlowRunner::readPreliminary()
{
    QStringList readNames;
    for (const QString& target : m_targets) {
        readNames.append(QStringLiteral("init_boot_") + target);
    }
    if (m_needsOtherSlot) {
        readNames << QStringLiteral("boot_a") << QStringLiteral("boot_b")
                  << QStringLiteral("vbmeta_system_a") << QStringLiteral("vbmeta_system_b");
    }

    status(QStringLiteral("读取%1所选槽位，准备现场修补…").arg(prefix()));
    const QString sourcePrefix = isWuji() ? QStringLiteral("wuji_source_")
                                          : QStringLiteral("gen5_source_");
    const qsizetype total = readNames.size();
    qsizetype done = 0;
    for (const QString& name : readNames) {
        if (!checkCancelled()) return false;
        const swt::edl::PartitionInfo* partition = requirePartition(name);
        if (!partition) return false;
        QByteArray data;
        if (!readPartitionData(*partition, sourcePrefix + name + QStringLiteral(".img"), &data)) {
            return failFrom(QStringLiteral("%1预检回读失败。").arg(prefix()));
        }
        m_sourceHashes.insert(name, sha256Hex(data));
        // boot 分区可达 100 MiB，只在需要修补的 init_boot 上保留镜像字节。
        if (name.startsWith(QLatin1String("init_boot_"))) {
            m_sourceImages.insert(name, data);
        }
        ++done;
        report(28 + static_cast<int>(17 * done / std::max<qsizetype>(1, total)));
    }

    if (m_needsOtherSlot) {
        QHash<QString, QString> pairs;
        for (const QString& name : { QStringLiteral("boot_a"), QStringLiteral("boot_b"),
                                     QStringLiteral("vbmeta_system_a"),
                                     QStringLiteral("vbmeta_system_b") }) {
            pairs.insert(name, m_sourceHashes.value(name));
        }
        QString sameSystemError;
        if (!Y700DeviceCheck::verifySameSystem(pairs, m_ctx.request.model, &sameSystemError)) {
            return fail(sameSystemError);
        }
        log(QStringLiteral("%1 A/B 启动链与系统签名一致（boot / vbmeta_system）。").arg(prefix()));
    }
    report(45);
    return true;
}

// ── 6) 生成待写镜像 ─────────────────────────────────────────────────────────

bool RootFlowRunner::writeBuildJson()
{
    QJsonObject root;
    root.insert(QStringLiteral("model"), modelName());
    root.insert(QStringLiteral("manager"), m_ctx.profile.packageName);
    QJsonArray targetSlots;
    for (const QString& target : m_targets) targetSlots.append(target);
    root.insert(QStringLiteral("target_slots"), targetSlots);
    root.insert(QStringLiteral("boot_slot"), m_targetSlot);

    QJsonObject sources;
    for (auto it = m_mapRawHash.constBegin(); it != m_mapRawHash.constEnd(); ++it) {
        sources.insert(it.key(), it.value());
    }
    root.insert(QStringLiteral("init_boot_sources"), sources);

    QJsonObject generated;
    for (auto it = m_generated.constBegin(); it != m_generated.constEnd(); ++it) {
        generated.insert(it.key(), it.value());
    }
    root.insert(QStringLiteral("generated"), generated);
    root.insert(QStringLiteral("raw_init_boot"), true);
    root.insert(QStringLiteral("vbmeta_parsed"), false);
    root.insert(QStringLiteral("hardware_tested"), false);

    const QString name = isWuji() ? QStringLiteral("wuji-build.json")
                                  : QStringLiteral("gen5-build.json");
    return writeJsonFile(artifact(name), root, m_error);
}

bool RootFlowRunner::buildImages()
{
    const QString imagePrefix = isWuji() ? QStringLiteral("wuji_root_")
                                         : QStringLiteral("gen5_root_");
    const QString imageFolder = isWuji() ? QStringLiteral("wuji") : QStringLiteral("gen5");

    for (const QString& target : m_targets) {
        if (!checkCancelled()) return false;
        const QString partitionName = QStringLiteral("init_boot_") + target;
        const swt::edl::PartitionInfo* partition = requirePartition(partitionName);
        if (!partition) return false;
        const QByteArray original = m_sourceImages.value(partitionName);
        if (original.isEmpty()) {
            return fail(QStringLiteral("%1回读长度不完整：%2").arg(prefix(), partitionName));
        }
        if (sha256Hex(original) != m_sourceHashes.value(partitionName)) {
            return fail(QStringLiteral("%1回读内容在核验后发生变化：%2").arg(prefix(), partitionName));
        }

        QByteArray patched;
        QString patchError;
        if (!LkmPatcher::patchUnsignedInitBoot(original, m_initLoaderPath, m_modulePath, &patched,
                                               &patchError)) {
            if (patchError.isEmpty()) {
                return fail(QStringLiteral("%1 init_boot 修补失败。").arg(prefix()));
            }
            // LkmPatcher 是镜像层共用实现，部分文案按「五代」写死或省略机型前缀；
            // 这里按当前代补齐/纠正前缀，保证 UI 看到的是原工具文案。
            QString message = patchError;
            if (message.startsWith(QLatin1String("五代")) || message.startsWith(QLatin1String("无极"))) {
                message.replace(0, 2, prefix());
            } else {
                const bool asciiStart = !message.isEmpty() && message.at(0).unicode() < 128;
                message = prefix() + (asciiStart ? QStringLiteral(" ") : QString()) + message;
            }
            return fail(message);
        }
        const QString fileName = QStringLiteral("%1_init_boot%2.img")
                                     .arg(imageFolder, target == QStringLiteral("a")
                                                           ? QString()
                                                           : QStringLiteral("_b"));
        const QString filePath = artifact(fileName);
        if (!writeWholeFile(filePath, patched, m_error)) return false;
        if (static_cast<quint64>(patched.size()) != partition->sectorCount() * kGptSectorBytes) {
            return fail(QStringLiteral("%1生成镜像与所选槽位容量不符。").arg(prefix()));
        }
        m_mapInit.insert(target, filePath);
        m_mapRawHash.insert(target, sha256Hex(original));
        m_generated.insert(filePath, sha256Hex(patched));
        log(QStringLiteral("已生成 %1 槽 init_boot 镜像（%2 字节）。").arg(slotUpper(target)).arg(patched.size()));
    }

    // 写入目标集合必须与所选槽位一致（Bp.A(regions, "init_boot")）。
    QStringList expectedInit;
    for (const QString& target : m_targets) {
        expectedInit.append(QStringLiteral("init_boot_") + target);
    }
    expectedInit.sort();
    QStringList actualInit;
    for (const QString& target : m_targets) {
        if (m_mapInit.contains(target)) actualInit.append(QStringLiteral("init_boot_") + target);
    }
    actualInit.sort();
    if (expectedInit != actualInit) {
        return fail(QStringLiteral("Root 写入目标与本次所选槽位不一致，未授权写入。"));
    }

    // efisp：efisp.efi 拷贝到分区容量大小（其余补零）。
    const swt::edl::PartitionInfo* efisp = requirePartition(QStringLiteral("efisp"));
    if (!efisp) return false;
    QByteArray efispData;
    if (!readWholeFile(m_efispPath, &efispData, m_error)) return false;
    const quint64 efispBytes = efisp->sectorCount() * kGptSectorBytes;
    if (efispBytes < static_cast<quint64>(efispData.size())) {
        return fail(isWuji() ? QStringLiteral("无极 efisp 容量不匹配。")
                             : QStringLiteral("五代 efisp 分区容量不符。"));
    }
    QByteArray efispImage(static_cast<qsizetype>(efispBytes), '\0');
    std::memcpy(efispImage.data(), efispData.constData(), static_cast<size_t>(efispData.size()));
    const QString efispFileName = isWuji() ? QStringLiteral("wuji_root_efisp.img")
                                           : QStringLiteral("gen5_root_efisp.img");
    const QString efispPath = artifact(efispFileName);
    if (!writeWholeFile(efispPath, efispImage, m_error)) return false;
    m_generated.insert(efispPath, sha256Hex(efispImage));
    log(QStringLiteral("已生成 efisp 镜像（%1 字节，%2 字节源文件 + 补零）。")
            .arg(efispBytes)
            .arg(efispData.size()));

    if (isWuji()) {
        // 无极：abl.img 原样写入每个目标槽的 abl 分区。
        const QString ablFileName = QStringLiteral("wuji_root_abl.img");
        const QString ablPath = artifact(ablFileName);
        QByteArray ablData;
        if (!readWholeFile(m_ablPath, &ablData, m_error)) return false;
        if (!writeWholeFile(ablPath, ablData, m_error)) return false;
        m_generated.insert(ablPath, sha256Hex(ablData));
        QStringList expectedAbl;
        for (const QString& target : m_targets) {
            const swt::edl::PartitionInfo* abl = requirePartition(QStringLiteral("abl_") + target);
            if (!abl) return false;
            if (abl->sectorCount() * kGptSectorBytes != 1048576) {
                return fail(QStringLiteral("无极 ABL 与所选槽位容量不符。"));
            }
            expectedAbl.append(QStringLiteral("abl_") + target);
        }
        expectedAbl.sort();
        QStringList actualAbl;
        for (const QString& target : m_targets) {
            if (optionalPartition(QStringLiteral("abl_") + target)) {
                actualAbl.append(QStringLiteral("abl_") + target);
            }
        }
        actualAbl.sort();
        if (expectedAbl != actualAbl) {
            return fail(QStringLiteral("Root 写入目标与本次所选槽位不一致，未授权写入。"));
        }
        log(QStringLiteral("已准备无极 abl 镜像（1048576 字节）。"));
    }

    if (!writeBuildJson()) return false;
    report(52);
    return true;
}

// ── 7) 写盘（整分区回读）+ 切槽 ─────────────────────────────────────────────

bool RootFlowRunner::ensureGeneratedLength(const QString& filePath,
                                           const swt::edl::PartitionInfo& partition,
                                           const QString& message)
{
    const qint64 expected = static_cast<qint64>(partition.sectorCount() * kGptSectorBytes);
    const qint64 actual = QFileInfo(filePath).size();
    if (actual != expected) return fail(message);
    return true;
}

bool RootFlowRunner::verifyGeneratedHash(const QString& filePath, const QString& expectedSha,
                                         const QString& message)
{
    QByteArray data;
    if (!readWholeFile(filePath, &data, m_error)) return false;
    if (sha256Hex(data) != expectedSha) return fail(message);
    return true;
}

bool RootFlowRunner::writePartitionImage(const swt::edl::PartitionInfo& partition,
                                         const QString& filePath, const QString& expectedSha,
                                         const QString& tag, bool checkExpected)
{
    const QString lengthMessage =
        isWuji() ? QStringLiteral("无极生成镜像与 GPT 长度不符。")
                 : QStringLiteral("五代生成镜像与 GPT 长度不符。");
    if (!ensureGeneratedLength(filePath, partition, lengthMessage)) return false;

    QByteArray data;
    if (!readWholeFile(filePath, &data, m_error)) return false;
    const QString sha = sha256Hex(data);
    if (checkExpected && !expectedSha.isEmpty() && sha != expectedSha) {
        return fail(QStringLiteral("无极镜像在核验后发生变化，停止后续写入。"));
    }

    QString ioError;
    if (!m_ctx.session->writePartitionVerified(partition, data, &ioError, tag)) {
        return fail(QStringLiteral("%1完整回读 SHA256 不符：%2；已停止后续写入和重启。%3")
                        .arg(prefix(), partition.name,
                             ioError.isEmpty() ? QString()
                                               : QStringLiteral("（%1）").arg(ioError)));
    }
    if (m_result) m_result->writtenHashes.insert(partition.name, sha);
    log(QStringLiteral("%1写入并完整回读一致：%2（%3 字节）")
            .arg(prefix(), partition.name)
            .arg(data.size()));
    return true;
}

bool RootFlowRunner::writeImages()
{
    if (!m_slot) return fail(QStringLiteral("尚未读取 GPT。"));

    // 写前切槽准备（只读）：Current == Target 时不做任何改写。
    if (!m_slot->prepareSwitch(m_targetSlot, m_error)) {
        return failFrom(QStringLiteral("准备切槽失败。"));
    }
    m_slot->setBeforeWrite([this] {
        m_writesStarted = true;
        if (m_result) m_result->writesStarted = true;
    });

    const QString freshPrefix = isWuji() ? QStringLiteral("wuji_fresh_gpt")
                                         : QStringLiteral("gen5_fresh_gpt");
    if (!m_slot->verifyUnchanged(
            freshPrefix, QStringLiteral("写入前%1 GPT 已变化，未刷写 efisp。").arg(prefix()),
            m_error)) {
        return failFrom(QStringLiteral("GPT 复核失败。"));
    }
    report(60);

    log(QStringLiteral("%1 GPT 复核一致，准备写入。").arg(prefix()));

    // 写入前最终确认（UI confirm 回调；没有回调视为已确认）。
    if (m_ctx.callbacks.confirm) {
        const QString confirmText =
            QStringLiteral("即将写入目标设备（端口 %1）：\n"
                           "目标槽位：%2（当前启动槽位：%3）\n"
                           "写入分区：%4\n"
                           "开始写盘后不可取消；每条写入都会整分区回读 SHA256，回读不符立即停止。\n\n"
                           "是否继续？")
                .arg(m_ctx.request.portName, writtenSlotsText(m_ctx.request.slotTarget),
                     slotUpper(m_currentSlot),
                     isWuji() ? QStringLiteral("abl / efisp / init_boot")
                              : QStringLiteral("efisp / init_boot"));
        if (!m_ctx.callbacks.confirm(confirmText)) {
            return fail(QStringLiteral("已取消写入，设备分区未被修改。"));
        }
    }

    // 从这里开始改设备（写盘阶段不可取消；回读不符立即停止）。
    m_writesStarted = true;
    if (m_result) m_result->writesStarted = true;
    log(QStringLiteral("%1写入只以整分区回读 SHA256 为准：传输确认（会话 INFO/ACK）不等于镜像回读"
                       "通过；回读不符立即停止后续写入与重启。")
            .arg(prefix()));
    status(QStringLiteral("%1开始写入；写盘阶段不可取消，任何回读不符都会立即停止。").arg(prefix()));

    const swt::edl::PartitionInfo* efisp = requirePartition(QStringLiteral("efisp"));
    if (!efisp) return false;

    if (isWuji()) {
        // 无极：先切槽 → abl（每槽）→ efisp → init_boot。
        if (!m_slot->executeSwitch(m_error)) return failFrom(QStringLiteral("切槽失败。"));
        report(70);

        const QString ablPath = artifact(QStringLiteral("wuji_root_abl.img"));
        const QString ablSha = m_generated.value(ablPath);
        for (const QString& target : m_targets) {
            const swt::edl::PartitionInfo* abl = requirePartition(QStringLiteral("abl_") + target);
            if (!abl) return false;
            const QString tag = QStringLiteral("wuji_abl")
                                + (target == QStringLiteral("a") ? QString() : QStringLiteral("_b"));
            if (!writePartitionImage(*abl, ablPath, ablSha, tag, true)) return false;
        }
        report(76);

        if (!writePartitionImage(*efisp, m_efispPath, m_generated.value(m_efispPath),
                                 QStringLiteral("wuji_efisp"), true)) {
            return false;
        }
        report(82);
    } else {
        // 五代：先 efisp → 切槽 → init_boot。
        const QString efispPath = artifact(QStringLiteral("gen5_root_efisp.img"));
        if (!verifyGeneratedHash(efispPath, m_generated.value(efispPath),
                                 QStringLiteral("五代 efisp 在核验后改变。"))) {
            return failFrom(QStringLiteral("efisp 核验失败。"));
        }
        if (!writePartitionImage(*efisp, efispPath, QString(), QStringLiteral("gen5_efisp"),
                                 false)) {
            return false;
        }
        report(72);

        if (!m_slot->executeSwitch(m_error)) return failFrom(QStringLiteral("切槽失败。"));
        report(80);
    }

    qsizetype writtenIndex = 0;
    for (const QString& target : m_targets) {
        const QString partitionName = QStringLiteral("init_boot_") + target;
        const swt::edl::PartitionInfo* partition = requirePartition(partitionName);
        if (!partition) return false;
        const QString filePath = m_mapInit.value(target);
        const QString imageHash = m_generated.value(filePath);
        if (!verifyGeneratedHash(filePath, imageHash,
                                 QStringLiteral("%1 init_boot 在核验后改变。").arg(prefix()))) {
            return failFrom(QStringLiteral("init_boot 核验失败。"));
        }
        status(QStringLiteral("写入%1 %2 槽 init_boot，完整回读核对…")
                   .arg(prefix(), slotUpper(target)));
        const QString tag = QStringLiteral("%1_init_boot%2")
                                .arg(isWuji() ? QStringLiteral("wuji") : QStringLiteral("gen5"),
                                     target == QStringLiteral("a") ? QString() : QStringLiteral("_b"));
        if (!writePartitionImage(*partition, filePath, imageHash, tag, isWuji())) return false;
        ++writtenIndex;
        report(80 + static_cast<int>(8 * writtenIndex / std::max<qsizetype>(1, m_targets.size())));
    }

    if (m_result) {
        m_result->imagesWritten = true;
        m_result->imagesVerified = true;
    }
    report(88);
    return true;
}

// ── 8) misc 清标记 → 重启 → 等 Android → 装管理器 ───────────────────────────

bool RootFlowRunner::finishAndInstall()
{
    const swt::edl::PartitionInfo* misc = requirePartition(QStringLiteral("misc"));
    if (!misc) return false;
    if (!clearAndroidBootFlags(m_ctx, *misc, m_error)) {
        return failFrom(QStringLiteral("清除 Recovery 启动标记失败。"));
    }
    report(92);

    if (!m_ctx.session->rebootToSystem(m_error)) {
        return failFrom(QStringLiteral("请求重启进入 Android 失败。"));
    }
    if (m_result) m_result->systemRequested = true;
    status(QStringLiteral("已清除 Recovery 启动请求并请求进入 Android，等待系统与 ADB 授权后安装所选"
                          "管理器。"));
    report(95);

    if (!waitForAndroidBoot(m_ctx, 10 * 60 * 1000, m_error)) {
        return failFrom(QStringLiteral("等待 Android 启动失败。"));
    }
    report(98);

    if (!installManagerApkForSlot(m_ctx, m_targetSlot, QString(), m_error)) {
        return failFrom(QStringLiteral("安装管理器失败。"));
    }
    report(100);
    if (m_result) m_result->success = true;
    return true;
}

// ── 入口 ────────────────────────────────────────────────────────────────────

bool RootFlowRunner::run(QString* error)
{
    QString localError;
    m_error = error ? error : &localError;

    const Y700Model expectedModel = isWuji() ? Y700Model::Wuji : Y700Model::Gen5;
    if (m_ctx.request.model != expectedModel) {
        return fail(QStringLiteral("请求机型与%1流程不符，未写入。").arg(prefix()));
    }
    if (!m_ctx.session || !m_ctx.resources) {
        return fail(QStringLiteral("Root 上下文不完整（缺少 9008 会话或资源），未写入。"));
    }
    if (m_stage.isEmpty()) {
        return fail(QStringLiteral("会话工作目录为空，未写入。"));
    }

    if (!prepareResources()) return false;
    if (!connectLoader()) return false;
    if (!readLayout()) return false;
    if (!detectSlots()) return false;
    if (!readPreliminary()) return false;
    if (!buildImages()) return false;
    if (!writeImages()) return false;
    if (!finishAndInstall()) return false;

    log(QStringLiteral("%1 Root 完成：已写入 %2。").arg(prefix(), writtenSlotsText(m_ctx.request.slotTarget)));
    return true;
}

// ── 公开入口 ────────────────────────────────────────────────────────────────

bool runGen5Root(RootContext& ctx, QString* error)
{
    RootFlowRunner runner(ctx, false);
    return runner.run(error);
}

bool runWujiRoot(RootContext& ctx, QString* error)
{
    RootFlowRunner runner(ctx, true);
    return runner.run(error);
}

} // namespace kc::root
