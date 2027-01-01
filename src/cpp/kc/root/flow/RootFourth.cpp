// ─────────────────────────────────────────────────────────────────────────────
//  四代 TB322FC：现场动态 Root + 恢复原版（移植自 Y700Remote cold v3.2.3 的
//  B\BJ.cs 四代段 / B\BC.cs 的 Bc 恢复前置，改用本项目原生 EDL 会话）。
//
//  动态 Root 骨架（SPEC-FLOWS §2）：
//    资源/管理器校验 → 读 ADB 事实（可选）→ 连 9008（失败再试一次）
//    → 读 GPT + `.358` 布局锚点 + 活动槽 → A/B 同系统核对
//    → 每目标槽读 8 个分区（OS4 再加 pvmfw）→ 本地生成（FourthPlan）
//    → 确认 → 切槽（prepare/execute）→ 逐分区写 + 整分区回读
//    → misc 清标记 → 重启 → 等 Android → 安装管理器。
//
//  恢复原版：同样连 9008/读 GPT/切槽，但镜像来自用户已解压原包（FourthRestore），
//  严格校验后按同写序写回，**不安装管理器**。
//
//  🔴 写盘阶段不可取消：一旦 WritesStarted，任何回读不符都立即停止后续写入与重启，
//     但不再响应用户取消（避免半写状态被误当成"已取消"）。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/root/RootFlow.h"

#include "kc/root/RootEdlSession.h"
#include "kc/root/Y700Resources.h"
#include "kc/root/flow/FourthPlan.h"
#include "kc/root/flow/FourthRestore.h"
#include "kc/root/flow/GptSlot.h"
#include "kc/root/flow/RootAndroid.h"
#include "kc/root/flow/Y700DeviceCheck.h"
#include "kc/security/Sha256.h"
#include "kc/tools/PlatformToolsManager.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QStringList>

#include <algorithm>
#include <memory>

namespace kc::root {

namespace {

constexpr int kAndroidBootTimeoutMs = 10 * 60 * 1000;
constexpr quint64 kMaxBootPartitionBytes = 256ULL * 1024 * 1024;

/// 四代动态 Root 的内核白名单（原工具 Ba.A 硬编码）。
const char* const kFourthKernelRelease =
    "6.6.118-android15-8-g350f378eb496-ab14943902-4k";
const char* const kDynamicAblSha256 =
    "64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84";

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

QString sha256Hex(const QByteArray& data)
{
    return QString::fromLatin1(kc::crypto::sha256(data).toHex());
}

bool readWholeFile(const QString& path, QByteArray* out, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return fail(error, QStringLiteral("读取会话文件失败：%1").arg(path));
    }
    *out = file.readAll();
    if (file.error() != QFileDevice::NoError) {
        return fail(error, QStringLiteral("读取会话文件失败：%1").arg(path));
    }
    return true;
}

bool writeWholeFile(const QString& path, const QByteArray& data, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        return fail(error, QStringLiteral("写入会话文件失败：%1").arg(path));
    }
    if (file.write(data) != data.size()) {
        return fail(error, QStringLiteral("写入会话文件不完整：%1").arg(path));
    }
    return true;
}

bool writeJsonFile(const QString& path, const QJsonObject& object, QString* error)
{
    return writeWholeFile(path, QJsonDocument(object).toJson(QJsonDocument::Indented), error);
}

/// ADB 侧的四代识别事实（BT.a 的子集；不可用时 available=false，流程按无上下文继续）。
struct FourthFacts {
    bool available = false;
    QString serial;
    QString slot; ///< "a" / "b"
    QString fingerprint;
    QString buildDisplay;
    QString buildIncremental;
    QString kernelRelease;
    bool supported = false;     ///< 属性里确认了 TB322FC
    bool otherLenovo = false;   ///< 检测到其它联想机型
    QString otherModel;
    bool hyperOsHint = false;   ///< 存在 MIUI/HyperOS 属性
    FourthStockSigning stock;
};

QHash<QString, QString> parseGetprop(const QString& text)
{
    QHash<QString, QString> properties;
    static const QRegularExpression bracketPattern(QStringLiteral("^\\[([^\\]]+)\\]:\\s*\\[(.*)\\]$"));
    const QStringList lines = text.split(QLatin1Char('\n'));
    for (const QString& rawLine : lines) {
        const QString line = rawLine.trimmed();
        if (line.isEmpty()) continue;
        const QRegularExpressionMatch match = bracketPattern.match(line);
        if (match.hasMatch()) {
            properties.insert(match.captured(1), match.captured(2).trimmed());
            continue;
        }
        const qsizetype equals = line.indexOf(QLatin1Char('='));
        if (equals > 0) {
            properties.insert(line.left(equals).trimmed(), line.mid(equals + 1).trimmed());
        }
    }
    return properties;
}

bool parseFourPartVersion(const QString& text, QVector<int>* out)
{
    const QStringList parts = text.split(QLatin1Char('.'));
    if (parts.size() != 4) return false;
    QVector<int> values;
    for (const QString& part : parts) {
        bool ok = false;
        const int value = part.toInt(&ok);
        if (!ok || value < 0 || value > 9999) return false;
        values.append(value);
    }
    if (out) *out = values;
    return true;
}

bool versionLessThan(const QString& left, const QString& right)
{
    QVector<int> a;
    QVector<int> b;
    if (!parseFourPartVersion(left, &a) || !parseFourPartVersion(right, &b)) return false;
    return std::lexicographical_compare(a.cbegin(), a.cend(), b.cbegin(), b.cend());
}

/// 从 fingerprint 里提取唯一的 ZUXOS 版本（Bb.A）。
bool extractZuxosVersion(const QString& fingerprint, QString* version, QString* error)
{
    static const QRegularExpression pattern(
        QStringLiteral("(?:^|[/_\\s])ZUXOS[_-](\\d{1,4}\\.\\d{1,4}\\.\\d{1,4}\\.\\d{1,4})"
                       "(?=[_/:\\s]|$)"),
        QRegularExpression::CaseInsensitiveOption);
    QStringList versions;
    auto matches = pattern.globalMatch(fingerprint);
    while (matches.hasNext()) {
        const QString found = matches.next().captured(1);
        if (!versions.contains(found)) versions.append(found);
    }
    if (versions.size() > 1) {
        return fail(error, QStringLiteral("四代原系统指纹存在多个版本，停止自动签名。"));
    }
    if (versions.isEmpty()) return true;
    if (!parseFourPartVersion(versions.first(), nullptr)) {
        return fail(error, QStringLiteral("原系统版本号不完整。"));
    }
    if (version) *version = versions.first();
    return true;
}

} // namespace

// ─────────────────────────────────────────────────────────────────────────────
//  执行器
// ─────────────────────────────────────────────────────────────────────────────

class FourthFlowRunner {
public:
    FourthFlowRunner(RootContext& ctx, bool restore)
        : m_ctx(ctx)
        , m_result(ctx.result)
        , m_restore(restore)
        , m_stage(ctx.stageDir)
    {
    }

    bool run(QString* error);

private:
    bool runDynamic();
    bool runRestore();
    bool validateContext();
    bool collectFacts(bool strictKernel);
    bool connect();
    bool readLayout();
    bool readSameSystemCheck();
    bool readSlotImages(const QString& target, QHash<QString, QByteArray>* images);
    bool readRestoreDeviceImages(const QString& target, QHash<QString, QByteArray>* images);
    bool buildDynamicPlan(const QString& target, QHash<QString, QByteArray>& images);
    bool buildRestorePlan(const QString& target, QHash<QString, QByteArray>& images);
    bool writePlanArtifacts();
    bool confirmPlans();
    bool switchSlot();
    bool writeAll(bool restore);
    bool finish(bool installManager);

    bool failWith(const QString& message);
    bool failFrom(const QString& fallback);
    bool checkCancelled(bool writePhase = false);
    void report(int value);
    void status(const QString& text);
    void log(const QString& text);
    [[nodiscard]] QString artifact(const QString& name) const;
    [[nodiscard]] const swt::edl::PartitionInfo* partition(const QString& name) const;
    [[nodiscard]] const swt::edl::PartitionInfo* requirePartition(const QString& name);
    [[nodiscard]] quint64 partitionBytes(const swt::edl::PartitionInfo& info) const;

    RootContext& m_ctx;
    RootResult* m_result = nullptr;
    QString* m_error = nullptr;
    const bool m_restore;
    QString m_stage;
    int m_progress = 0;
    bool m_writesStarted = false;

    std::unique_ptr<GptSlot> m_slot;
    QString m_currentSlot;
    QString m_targetSlot;
    QStringList m_targets;
    bool m_needsOther = false;
    FourthFacts m_facts;

    QHash<QString, FourthPlanResult> m_plans;          ///< 槽 → 动态 Root 计划
    QHash<QString, FourthRestorePlan> m_restorePlans;  ///< 槽 → 恢复计划
};

bool FourthFlowRunner::failWith(const QString& message)
{
    if (m_error) *m_error = message;
    if (m_result) m_result->error = message;
    log(QStringLiteral("四代 Root 失败：%1").arg(message));
    return false;
}

bool FourthFlowRunner::failFrom(const QString& fallback)
{
    if (!m_error || m_error->isEmpty()) return failWith(fallback);
    return failWith(*m_error);
}

bool FourthFlowRunner::checkCancelled(bool writePhase)
{
    if (writePhase) return true; // 写盘阶段不可取消
    if (m_ctx.cancelled && m_ctx.cancelled->load(std::memory_order_relaxed)) {
        return failWith(QStringLiteral("操作已取消，尚未开始写入。"));
    }
    return true;
}

void FourthFlowRunner::report(int value)
{
    const int clamped = std::clamp(value, 0, 100);
    if (clamped <= m_progress) return;
    m_progress = clamped;
    if (m_ctx.callbacks.progress) m_ctx.callbacks.progress(clamped);
}

void FourthFlowRunner::status(const QString& text)
{
    if (m_ctx.callbacks.status) m_ctx.callbacks.status(text);
}

void FourthFlowRunner::log(const QString& text)
{
    if (m_ctx.callbacks.log) m_ctx.callbacks.log(text);
}

QString FourthFlowRunner::artifact(const QString& name) const
{
    return QDir(m_stage).filePath(name);
}

const swt::edl::PartitionInfo* FourthFlowRunner::partition(const QString& name) const
{
    if (!m_slot) return nullptr;
    return Y700DeviceCheck::uniquePartition(m_slot->snapshot().partitions, name);
}

const swt::edl::PartitionInfo* FourthFlowRunner::requirePartition(const QString& name)
{
    const swt::edl::PartitionInfo* info = partition(name);
    if (!info) failWith(QStringLiteral("四代必需分区缺失或重复：%1").arg(name));
    return info;
}

quint64 FourthFlowRunner::partitionBytes(const swt::edl::PartitionInfo& info) const
{
    return info.sectorCount() * kGptSectorBytes;
}

// ── 前置 ────────────────────────────────────────────────────────────────────

bool FourthFlowRunner::validateContext()
{
    if (m_ctx.request.model != Y700Model::Fourth) {
        return failWith(QStringLiteral("请求机型与四代流程不符，未写入。"));
    }
    if (!m_ctx.session) {
        return failWith(QStringLiteral("Root 上下文缺少 9008 会话，未写入。"));
    }
    if (m_stage.trimmed().isEmpty()) {
        return failWith(QStringLiteral("会话工作目录为空，未写入。"));
    }
    if (!m_restore) {
        if (!m_ctx.resources || !m_ctx.resources->loaded()) {
            return failWith(QStringLiteral("Root 资源尚未加载，无法开始四代流程。"));
        }
        if (m_ctx.profile.kind == RootManagerKind::None) {
            return failWith(QStringLiteral("未选择支持的管理器。"));
        }
        if (m_ctx.profile.kind == RootManagerKind::APatch) {
            if (m_ctx.profile.apkPath.isEmpty() || m_ctx.profile.kpimgPath.isEmpty()
                || m_ctx.profile.kptoolsPath.isEmpty()) {
                return failWith(QStringLiteral("内置动态 Root 工具缺失或损坏：kptools.exe / kpimg"));
            }
        } else if (m_ctx.profile.apkPath.isEmpty()
                   || m_ctx.profile.initLoaderPath.isEmpty()
                   || m_ctx.profile.modulePath.isEmpty()) {
            return failWith(QStringLiteral("Root 配套文件缺失或损坏：管理器资源不完整。"));
        }
    } else if (m_ctx.request.firmwareDir.trimmed().isEmpty()) {
        return failWith(QStringLiteral(
            "恢复原版需要选择已解压的原厂完整刷机包目录（包含 boot.img / init_boot.img / "
            "vbmeta.img，可选 abl.img）。预制 profile / 云端原版资源在本版本未接入，"
            "不会使用猜测的镜像。"));
    }
    if (m_result) {
        m_result->model = Y700Model::Fourth;
        m_result->stageDir = m_stage;
        if (!m_restore) m_result->managerLabel = m_ctx.profile.label;
    }
    return true;
}

bool FourthFlowRunner::collectFacts(bool strictKernel)
{
    m_facts = FourthFacts{};
    kc::PlatformToolsManager tools([this](const QString& line) { log(line); });
    tools.ensureToolsExist();
    if (!QFileInfo::exists(tools.adbPath())) {
        log(QStringLiteral("未找到可用的 adb，按「无 ADB 事实」继续（ABL 分路需要原系统版本时会"
                           "拒绝继续）。"));
        return true;
    }

    const auto devices = tools.executeAdb(QStringLiteral("devices -l"), 20000, QString());
    const QVector<AdbDeviceEntry> entries =
        parseAdbDevicesOutput(devices.output + devices.error);
    if (entries.size() > 1) {
        return failWith(QStringLiteral("检测到多台 ADB 设备，请只连接待识别的平板。"));
    }
    if (entries.isEmpty()) {
        log(QStringLiteral("未检测到 ADB 设备（可能已在 9008），按「无 ADB 事实」继续。"));
        return true;
    }
    const AdbDeviceEntry& device = entries.first();
    if (device.state != QStringLiteral("device")) {
        return failWith(device.state == QStringLiteral("unauthorized")
                            ? QStringLiteral("ADB 尚未授权，请在平板允许这台电脑。")
                            : QStringLiteral("设备当前不在已授权的 Android 系统中，请启动系统后识别。"));
    }
    m_facts.available = true;
    m_facts.serial = device.serial;

    const auto propertiesResult =
        tools.executeAdb(QStringLiteral("shell getprop"), 60000, device.serial);
    if (!propertiesResult.success && propertiesResult.output.isEmpty()
        && propertiesResult.error.isEmpty()) {
        log(QStringLiteral("读取系统属性失败，按「无 ADB 事实」继续。"));
        m_facts.available = false;
        return true;
    }
    const QHash<QString, QString> properties =
        parseGetprop(propertiesResult.output + propertiesResult.error);
    m_facts.fingerprint = properties.value(QStringLiteral("ro.build.fingerprint"));
    m_facts.buildDisplay = properties.value(QStringLiteral("ro.build.display.id"));
    m_facts.buildIncremental = properties.value(QStringLiteral("ro.build.version.incremental"));

    const QString bootCompleted = properties.value(QStringLiteral("sys.boot_completed"));
    const QString bootMode = properties.value(QStringLiteral("ro.bootmode"));
    if (bootCompleted != QStringLiteral("1")
        || QRegularExpression(QStringLiteral("recovery|sideload"),
                              QRegularExpression::CaseInsensitiveOption)
               .match(bootMode)
               .hasMatch()) {
        return failWith(QStringLiteral("Android 系统尚未完成启动，请进入系统后重新识别。"));
    }

    m_facts.kernelRelease =
        tools.executeAdb(QStringLiteral("shell uname -r"), 20000, device.serial).output.trimmed();
    if (strictKernel && !m_facts.kernelRelease.isEmpty()
        && m_facts.kernelRelease != QString::fromLatin1(kFourthKernelRelease)) {
        return failWith(QStringLiteral(
            "当前内核的现场修补兼容性未验证，请使用手动方式；GKI 不能通过原分区现场生成。"));
    }

    const QString slotSuffix = properties.value(QStringLiteral("ro.boot.slot_suffix"));
    if (slotSuffix == QStringLiteral("_a")) m_facts.slot = QStringLiteral("a");
    else if (slotSuffix == QStringLiteral("_b")) m_facts.slot = QStringLiteral("b");
    else {
        return failWith(QStringLiteral("当前 A/B 槽位未识别，未请求进入9008。"));
    }

    const QStringList modelKeys = {
        QStringLiteral("ro.product.model_for_attestation"),
        QStringLiteral("ro.product.device_for_attestation"),
        QStringLiteral("ro.product.name_for_attestation"),
        QStringLiteral("ro.boot.product.hardware.sku"),
        QStringLiteral("ro.boot.hardware.sku"),
        QStringLiteral("ro.product.vendor.model"),
        QStringLiteral("ro.product.odm.model"),
        QStringLiteral("ro.product.model"),
        QStringLiteral("ro.product.vendor.device"),
        QStringLiteral("ro.product.odm.device"),
        QStringLiteral("ro.product.device"),
        QStringLiteral("ro.product.vendor.name"),
        QStringLiteral("ro.product.name"),
    };
    static const QRegularExpression modelPattern(
        QStringLiteral("(?<![A-Z0-9])TB(?:[0-9]{3}|9707)[A-Z]{1,3}(?![A-Z0-9])"),
        QRegularExpression::CaseInsensitiveOption);
    static const QRegularExpression tb322fcPattern(
        QStringLiteral("(?<![A-Z0-9])TB322FC(?![A-Z0-9])"),
        QRegularExpression::CaseInsensitiveOption);
    for (const QString& key : modelKeys) {
        const QString value = properties.value(key);
        if (value.isEmpty()) continue;
        if (tb322fcPattern.match(value).hasMatch()) m_facts.supported = true;
        auto matches = modelPattern.globalMatch(value);
        while (matches.hasNext()) {
            const QString found = matches.next().captured(0);
            if (found.compare(QStringLiteral("TB322FC"), Qt::CaseInsensitive) != 0) {
                m_facts.otherLenovo = true;
                m_facts.otherModel = found;
            }
        }
    }
    if (m_facts.otherLenovo) {
        return failWith(QStringLiteral("检测到不兼容机型 %1，已停止进入9008及刷写。")
                            .arg(m_facts.otherModel));
    }

    m_facts.hyperOsHint = !properties.value(QStringLiteral("ro.mi.os.version.name")).isEmpty()
        || !properties.value(QStringLiteral("ro.miui.ui.version.name")).isEmpty();
    const bool oplusHint =
        !properties.value(QStringLiteral("ro.build.version.opporom")).isEmpty()
        || !properties.value(QStringLiteral("ro.build.version.oplusrom")).isEmpty();

    QString version;
    if (!extractZuxosVersion(m_facts.fingerprint, &version, m_error)) {
        return failWith(m_error && !m_error->isEmpty() ? *m_error : QString());
    }
    if (!version.isEmpty()) {
        // 展示版本号（display/incremental）必须与指纹版本一致（Bb.A 的属性冲突检查）。
        QVector<int> expected;
        parseFourPartVersion(version, &expected);
        static const QRegularExpression versionPattern(
            QStringLiteral("(?<![\\d.])\\d{1,4}\\.\\d{1,4}\\.\\d{1,4}\\.\\d{1,4}(?![\\d.])"));
        const QString combined = m_facts.buildDisplay + QLatin1Char(' ') + m_facts.buildIncremental;
        auto matches = versionPattern.globalMatch(combined);
        while (matches.hasNext()) {
            const QString candidate = matches.next().captured(0);
            QVector<int> parsed;
            if (parseFourPartVersion(candidate, &parsed) && parsed != expected) {
                return failWith(QStringLiteral("四代原系统版本属性冲突，停止自动签名。"));
            }
        }
    }
    m_facts.stock.firmware = version;
    m_facts.stock.present = !version.isEmpty() && m_facts.supported && !m_facts.otherLenovo
        && !m_facts.hyperOsHint && !oplusHint;
    m_facts.stock.legacy =
        m_facts.stock.present && versionLessThan(version, QStringLiteral("1.5.10.183"));

    if (m_result && !m_restore) {
        m_result->systemName = m_facts.buildDisplay.isEmpty() ? m_facts.fingerprint
                                                              : m_facts.buildDisplay;
    }
    log(QStringLiteral("ADB 事实：序列号 %1；槽位 %2；内核 %3；系统 %4；原系统签名 %5")
            .arg(m_facts.serial, slotUpper(m_facts.slot), m_facts.kernelRelease,
                 m_facts.buildDisplay.isEmpty() ? QStringLiteral("未知") : m_facts.buildDisplay,
                 m_facts.stock.present
                     ? QStringLiteral("%1（%2）")
                           .arg(m_facts.stock.firmware,
                                m_facts.stock.legacy ? QStringLiteral("legacy")
                                                     : QStringLiteral("新版签名"))
                     : QStringLiteral("不可用（移植系统或属性不完整）")));
    return true;
}

// ── 连接 / GPT / 槽位 ───────────────────────────────────────────────────────

bool FourthFlowRunner::connect()
{
    if (!m_ctx.resources) {
        return failWith(QStringLiteral("Root 资源尚未加载，无法读取 loader.melf。"));
    }
    QString resolveError;
    const QString loaderPath =
        m_ctx.resources->resolve(QStringLiteral("loader.melf"), &resolveError);
    if (loaderPath.isEmpty()) {
        return failWith(QStringLiteral("Root 配套文件缺失或损坏：%1。请重新下载或导入配套资源。")
                            .arg(QStringLiteral("loader.melf")));
    }

    status(m_restore ? QStringLiteral("四代进入9008，准备恢复原版…")
                     : QStringLiteral("自动进入9008，准备提取实际启动分区…"));

    RootEdlSession::Config config;
    config.portName = m_ctx.request.portName;
    config.saharaImages = { qMakePair(quint32(13), loaderPath) };
    config.storage = swt::edl::StorageType::Ufs;

    QString lastError;
    for (int attempt = 0; attempt < 2; ++attempt) {
        if (!checkCancelled()) return false;
        swt::edl::DeviceInfo info;
        QString connectError;
        if (m_ctx.session->connect(config, &info, &connectError)) {
            log(QStringLiteral("已建立 9008 Firehose 会话；端口：%1")
                    .arg(info.portName.isEmpty() ? m_ctx.request.portName : info.portName));
            report(10);
            return true;
        }
        lastError = connectError;
        log(QStringLiteral("9008 引导握手失败（第 %1 次）：%2")
                .arg(attempt + 1)
                .arg(connectError));
        m_ctx.session->close();
    }
    return failWith(QStringLiteral(
                        "9008 引导握手未建立。尚未开始分区写入，此错误不等于端口被占用。请保留握手"
                        "日志。%1")
                        .arg(lastError));
}

bool FourthFlowRunner::readLayout()
{
    m_slot = std::make_unique<GptSlot>(*m_ctx.session, m_stage,
                                       [this](const QString& line) { log(line); });
    if (!m_slot->readSnapshot(m_error)) return failFrom(QStringLiteral("读取 GPT 失败。"));
    report(18);

    const QVector<swt::edl::PartitionInfo>& partitions = m_slot->snapshot().partitions;
    QStringList missing;
    for (const QString& name : fourthRequiredGptPartitions()) {
        if (!Y700DeviceCheck::uniquePartition(partitions, name)) missing.append(name);
    }
    if (!missing.isEmpty()) {
        return failWith(QStringLiteral("四代必需分区缺失或重复：%1").arg(missing.join(QStringLiteral("、"))));
    }
    if (!verifyFourthLayoutAnchors(partitions, m_error)) {
        return failFrom(QStringLiteral("四代 GPT 布局校验失败。"));
    }
    report(22);

    const QString adbSlot = m_facts.available ? m_facts.slot : QString();
    if (!adbSlot.isEmpty()) {
        m_slot->setExpectedCurrentSlot(
            adbSlot, QStringLiteral("Android 槽位与实际 GPT 路由不一致，停止提取后的修补"));
    } else {
        log(QStringLiteral("未提供 ADB 槽位事实，以 GPT 活动槽为准（跳过 ADB/GPT 槽位交叉校验）。"));
    }
    if (!m_slot->determineCurrent(m_error)) return failFrom(QStringLiteral("判定活动槽失败。"));

    m_currentSlot = m_slot->currentSlot();
    m_targets = slotTargets(m_ctx.request.slotTarget);
    m_targetSlot = targetSlotForCurrent(m_ctx.request.slotTarget, m_currentSlot);
    m_needsOther = slotNeedsOtherSide(m_ctx.request.slotTarget, m_currentSlot);
    log(QStringLiteral("Root 目标槽位：%1；当前槽位：%2")
            .arg(slotUpper(m_targetSlot), slotUpper(m_currentSlot)));
    if (m_result) {
        m_result->currentSlot = m_currentSlot;
        m_result->writtenSlots = writtenSlotsText(m_ctx.request.slotTarget);
    }

    const swt::edl::PartitionInfo* misc = partition(QStringLiteral("misc"));
    if (!misc || misc->lun != 0 || misc->sectorCount() < 1) {
        return failWith(QStringLiteral("misc 分区无效，未请求启动 Recovery。"));
    }
    log(QStringLiteral("四代 GPT 校验通过：%1 个分区（跨 %2 个 LUN），`%3` 布局锚点一致。")
            .arg(partitions.size())
            .arg(m_slot->snapshot().luns.size())
            .arg(QStringLiteral(".358")));
    report(25);
    return true;
}

bool FourthFlowRunner::readSameSystemCheck()
{
    if (!m_needsOther) return true;
    status(QStringLiteral("读取 A/B 系统签名，核对所选槽位…"));
    const swt::edl::PartitionInfo* left = requirePartition(QStringLiteral("vbmeta_system_a"));
    if (!left) return false;
    const swt::edl::PartitionInfo* right = requirePartition(QStringLiteral("vbmeta_system_b"));
    if (!right) return false;
    QByteArray leftData;
    QByteArray rightData;
    if (!m_ctx.session->readPartition(*left, &leftData, m_error)) {
        return failFrom(QStringLiteral("读取 vbmeta_system_a 失败。"));
    }
    if (!m_ctx.session->readPartition(*right, &rightData, m_error)) {
        return failFrom(QStringLiteral("读取 vbmeta_system_b 失败。"));
    }
    if (!checkCancelled()) return false;
    if (!verifyFourthSameSystem(leftData, rightData, m_error)) {
        return failFrom(QStringLiteral("A/B 同系统校验失败。"));
    }
    log(QStringLiteral("A/B 底层系统签名一致（vbmeta_system_a == vbmeta_system_b）。"));
    report(28);
    return true;
}

bool FourthFlowRunner::readSlotImages(const QString& target, QHash<QString, QByteArray>* images)
{
    if (!images) return failWith(QStringLiteral("内部错误：镜像输出为空。"));
    images->clear();
    const QStringList names = fourthSlotPartitions();
    const qsizetype total = names.size();
    qsizetype done = 0;
    for (const QString& name : names) {
        if (!checkCancelled()) return false;
        const swt::edl::PartitionInfo* info =
            requirePartition(name + QLatin1Char('_') + target);
        if (!info) return false;
        const quint64 bytes = partitionBytes(*info);
        if (bytes == 0 || bytes > kMaxBootPartitionBytes) {
            return failWith(QStringLiteral("实际启动分区容量不支持自动修补：%1")
                                .arg(info->name));
        }
        QByteArray data;
        QString ioError;
        if (!m_ctx.session->readPartition(*info, &data, &ioError)) {
            return failWith(ioError.isEmpty()
                                ? QStringLiteral("分区回读失败：%1").arg(info->name)
                                : ioError);
        }
        if (static_cast<quint64>(data.size()) != bytes) {
            return failWith(QStringLiteral("分区回读不完整：%1").arg(info->name));
        }
        images->insert(name, data);
        const QString compat = artifact(QStringLiteral("compat_%1_%2.img").arg(name, target));
        if (!writeWholeFile(compat, data, nullptr)) {
            log(QStringLiteral("写入排障文件失败：%1").arg(compat));
        }
        ++done;
        report(30 + static_cast<int>(10 * done / std::max<qsizetype>(1, total)));
    }

    // OS4 移植包需要额外的 pvmfw 分区参与启动链核验。
    if (sha256Hex(images->value(QStringLiteral("abl")))
        == QString::fromLatin1(kDynamicAblSha256)) {
        const swt::edl::PartitionInfo* pvmfw =
            requirePartition(QStringLiteral("pvmfw_") + target);
        if (!pvmfw) return failWith(QStringLiteral("OS4 底层核验缺少分区：pvmfw"));
        QByteArray data;
        if (!m_ctx.session->readPartition(*pvmfw, &data, m_error)) {
            return failFrom(QStringLiteral("读取 pvmfw 失败。"));
        }
        images->insert(QStringLiteral("pvmfw"), data);
        log(QStringLiteral("检测到 OS4 移植包（ABL %1…），已补读 pvmfw 分区。")
                .arg(QString::fromLatin1(kDynamicAblSha256).left(8)));
    }
    report(42);
    return true;
}

bool FourthFlowRunner::readRestoreDeviceImages(const QString& target,
                                               QHash<QString, QByteArray>* images)
{
    if (!images) return failWith(QStringLiteral("内部错误：镜像输出为空。"));
    images->clear();
    // 只读「校验需要但不写」的分区：dtbo / vendor_boot / pvmfw / abl / vbmeta_system。
    // pvmfw 只在部分固件存在，且仅当原包 vbmeta 引用它时才需要；存在则读、缺失不报错。
    const QStringList names = { QStringLiteral("dtbo"), QStringLiteral("vendor_boot"),
                                QStringLiteral("abl"), QStringLiteral("vbmeta_system") };
    const qsizetype total = names.size();
    qsizetype done = 0;
    for (const QString& name : names) {
        if (!checkCancelled()) return false;
        const swt::edl::PartitionInfo* info =
            requirePartition(name + QLatin1Char('_') + target);
        if (!info) return false;
        QByteArray data;
        QString ioError;
        if (!m_ctx.session->readPartition(*info, &data, &ioError)) {
            return failWith(ioError.isEmpty()
                                ? QStringLiteral("分区回读失败：%1").arg(info->name)
                                : ioError);
        }
        images->insert(name, data);
        ++done;
        report(30 + static_cast<int>(10 * done / std::max<qsizetype>(1, total)));
    }
    if (const swt::edl::PartitionInfo* pvmfw =
            partition(QStringLiteral("pvmfw_") + target)) {
        QByteArray data;
        if (m_ctx.session->readPartition(*pvmfw, &data, m_error)) {
            images->insert(QStringLiteral("pvmfw"), data);
        } else {
            log(QStringLiteral("读取 pvmfw 失败（非必需分区）：%1").arg(m_error ? *m_error : QString()));
        }
    }
    report(42);
    return true;
}

// ── 计划构建 ────────────────────────────────────────────────────────────────

bool FourthFlowRunner::buildDynamicPlan(const QString& target,
                                        QHash<QString, QByteArray>& images)
{
    status(QStringLiteral("现场修补 %1 槽，并核对签名…").arg(slotUpper(target)));
    FourthPlanInput input;
    input.slot = target;
    input.images = images;
    input.profile = m_ctx.profile;
    input.stock = m_facts.stock;
    input.adbFactsAvailable = m_facts.available;
    input.identitySupported = m_facts.supported;
    input.log = [this](const QString& line) { log(line); };

    const QStringList names = fourthSlotPartitions();
    for (const QString& name : names) {
        const swt::edl::PartitionInfo* info =
            requirePartition(name + QLatin1Char('_') + target);
        if (!info) return false;
        input.partitionBytes.insert(name, partitionBytes(*info));
    }
    if (images.contains(QStringLiteral("pvmfw"))) {
        const swt::edl::PartitionInfo* info =
            requirePartition(QStringLiteral("pvmfw_") + target);
        if (!info) return false;
        input.partitionBytes.insert(QStringLiteral("pvmfw"), partitionBytes(*info));
    }

    FourthPlanResult plan;
    if (!buildFourthPlan(input, *m_ctx.resources, m_stage, &plan, m_error)) {
        return failFrom(QStringLiteral("%1 槽计划构建失败。").arg(slotUpper(target)));
    }
    log(QStringLiteral("%1 槽生成完成：写入 %2；boot %3；ABL %4。")
            .arg(slotUpper(target), plan.writtenParts.join(QStringLiteral("/")),
                 plan.bootChanged ? QStringLiteral("已重建") : QStringLiteral("未变"),
                 plan.ablWritten ? plan.ablSource : QStringLiteral("不写")));
    m_plans.insert(target, plan);
    report(52);
    return true;
}

bool FourthFlowRunner::buildRestorePlan(const QString& target,
                                        QHash<QString, QByteArray>& images)
{
    status(QStringLiteral("校验原包镜像并核对启动链 · %1 槽…").arg(slotUpper(target)));
    FourthRestoreInput input;
    input.slot = target;
    input.firmwareDir = m_ctx.request.firmwareDir;
    input.deviceImages = images;
    input.log = [this](const QString& line) { log(line); };

    const QStringList names = { QStringLiteral("boot"), QStringLiteral("init_boot"),
                                QStringLiteral("vbmeta"), QStringLiteral("abl") };
    for (const QString& name : names) {
        const swt::edl::PartitionInfo* info =
            requirePartition(name + QLatin1Char('_') + target);
        if (!info) return false;
        input.partitionBytes.insert(name, partitionBytes(*info));
    }

    FourthRestorePlan plan;
    if (!buildFourthRestorePlan(input, *m_ctx.resources, m_stage, &plan, m_error)) {
        return failFrom(QStringLiteral("%1 槽恢复计划构建失败。").arg(slotUpper(target)));
    }
    log(QStringLiteral("%1 槽恢复计划：写入 %2%3。")
            .arg(slotUpper(target), plan.writtenParts.join(QStringLiteral("/")),
                 plan.systemName.isEmpty()
                     ? QString()
                     : QStringLiteral("（原版系统：%1）").arg(plan.systemName)));
    m_restorePlans.insert(target, plan);
    report(52);
    return true;
}

bool FourthFlowRunner::writePlanArtifacts()
{
    if (m_restore) {
        QJsonObject root;
        root.insert(QStringLiteral("schema"), 1);
        root.insert(QStringLiteral("kind"), QStringLiteral("restore_original"));
        root.insert(QStringLiteral("model"), modelKey(Y700Model::Fourth));
        root.insert(QStringLiteral("boot_slot"), m_targetSlot);
        QJsonArray targets;
        for (const QString& target : m_targets) targets.append(target);
        root.insert(QStringLiteral("selected_slots"), targets);
        QJsonObject generated;
        QStringList parts;
        for (const QString& target : m_targets) {
            const FourthRestorePlan& plan = m_restorePlans.value(target);
            for (auto it = plan.hashes.constBegin(); it != plan.hashes.constEnd(); ++it) {
                generated.insert(QStringLiteral("%1_%2").arg(it.key(), target), it.value());
            }
            parts += plan.writtenParts;
        }
        root.insert(QStringLiteral("generated"), generated);
        if (!writeJsonFile(artifact(QStringLiteral("dynamic-slots.json")), root, m_error)) {
            return failFrom(QStringLiteral("写入 dynamic-slots.json 失败。"));
        }
        return true;
    }

    QJsonObject slotsRoot;
    slotsRoot.insert(QStringLiteral("schema"), 1);
    slotsRoot.insert(QStringLiteral("kind"), QStringLiteral("fourth_dynamic_root"));
    slotsRoot.insert(QStringLiteral("model"), modelKey(Y700Model::Fourth));
    slotsRoot.insert(QStringLiteral("manager"), m_ctx.profile.packageName);
    slotsRoot.insert(QStringLiteral("boot_slot"), m_targetSlot);
    QJsonArray targets;
    for (const QString& target : m_targets) targets.append(target);
    slotsRoot.insert(QStringLiteral("selected_slots"), targets);
    QJsonObject generated;
    for (const QString& target : m_targets) {
        const FourthPlanResult& plan = m_plans.value(target);
        for (auto it = plan.hashes.constBegin(); it != plan.hashes.constEnd(); ++it) {
            generated.insert(QStringLiteral("%1_%2").arg(it.key(), target), it.value());
        }
    }
    slotsRoot.insert(QStringLiteral("generated"), generated);
    if (!writeJsonFile(artifact(QStringLiteral("dynamic-slots.json")), slotsRoot, m_error)) {
        return failFrom(QStringLiteral("写入 dynamic-slots.json 失败。"));
    }

    for (const QString& target : m_targets) {
        const FourthPlanResult& plan = m_plans.value(target);
        QJsonObject build;
        build.insert(QStringLiteral("schema"), 1);
        build.insert(QStringLiteral("manager"), m_ctx.profile.label);
        build.insert(QStringLiteral("slot"), target);
        build.insert(QStringLiteral("boot_changed"), plan.bootChanged);
        build.insert(QStringLiteral("os4"), plan.os4);
        build.insert(QStringLiteral("legacy_stock_signing"), plan.legacy);
        build.insert(QStringLiteral("abl_written"), plan.ablWritten);
        build.insert(QStringLiteral("abl_source"), plan.ablSource);
        build.insert(QStringLiteral("written_parts"),
                     QJsonArray::fromStringList(plan.writtenParts));
        QJsonObject hashes;
        for (auto it = plan.hashes.constBegin(); it != plan.hashes.constEnd(); ++it) {
            hashes.insert(it.key(), it.value());
        }
        build.insert(QStringLiteral("generated"), hashes);
        build.insert(QStringLiteral("signature_verified"), true);
        build.insert(QStringLiteral("prebuilt_firmware_used"), false);
        build.insert(QStringLiteral("stock_version"), m_facts.stock.firmware);
        if (!writeJsonFile(artifact(QStringLiteral("dynamic-build-%1.json").arg(target)), build,
                           m_error)) {
            return failFrom(QStringLiteral("写入 dynamic-build 记录失败。"));
        }
    }
    return true;
}

// ── 确认 / 切槽 / 写入 / 收尾 ───────────────────────────────────────────────

bool FourthFlowRunner::confirmPlans()
{
    QStringList lines;
    lines.append(m_restore ? QStringLiteral("即将恢复原版启动镜像：")
                           : QStringLiteral("即将写入现场生成的 Root 镜像："));
    lines.append(QStringLiteral("机型：Y700 四代 · TB322FC"));
    if (!m_restore) lines.append(QStringLiteral("管理器：%1").arg(m_ctx.profile.label));
    lines.append(QStringLiteral("系统：%1")
                     .arg(m_facts.buildDisplay.isEmpty() ? QStringLiteral("未知")
                                                         : m_facts.buildDisplay));
    lines.append(QStringLiteral("当前槽位：%1").arg(slotUpper(m_currentSlot)));
    lines.append(QStringLiteral("写入槽位：%1（启动槽：%2）")
                     .arg(writtenSlotsText(m_ctx.request.slotTarget),
                          slotUpper(m_targetSlot)));
    for (const QString& target : m_targets) {
        const QStringList parts = m_restore ? m_restorePlans.value(target).writtenParts
                                            : m_plans.value(target).writtenParts;
        lines.append(QStringLiteral("%1 槽分区：%2")
                         .arg(slotUpper(target), parts.join(QStringLiteral("、"))));
    }
    if (!m_restore) {
        bool anyBootChanged = false;
        QString ablSource;
        for (const QString& target : m_targets) {
            anyBootChanged = anyBootChanged || m_plans.value(target).bootChanged;
            if (ablSource.isEmpty()) ablSource = m_plans.value(target).ablSource;
        }
        lines.append(QStringLiteral("boot：%1；ABL：%2")
                         .arg(anyBootChanged ? QStringLiteral("重建（内核修补）")
                                             : QStringLiteral("保持原样"),
                              ablSource.isEmpty() ? QStringLiteral("不写")
                                                  : (ablSource == QStringLiteral("device")
                                                         ? QStringLiteral("保留原 ABL")
                                                         : QStringLiteral("写入 test-abl.bin"))));
        lines.append(QString());
        lines.append(QStringLiteral("会修改引导分区并用 AOSP 测试密钥重签 vbmeta；写入后整分区完整"
                                    "回读 SHA256 校验。"));
    } else {
        lines.append(QString());
        lines.append(QStringLiteral("只写回原包镜像，不安装 Root 管理器；写入后整分区完整回读。"));
    }
    lines.append(QStringLiteral("是否继续？"));

    const QString message = lines.join(QLatin1Char('\n'));
    log(message);
    if (m_ctx.callbacks.confirm && !m_ctx.callbacks.confirm(message)) {
        return failWith(QStringLiteral("用户取消，未写入设备。"));
    }
    if (!m_ctx.callbacks.confirm) {
        log(QStringLiteral("未提供确认回调，按已确认处理（无交互模式）。"));
    }
    return true;
}

bool FourthFlowRunner::switchSlot()
{
    if (!m_slot) return failWith(QStringLiteral("尚未读取 GPT。"));
    m_slot->setBeforeWrite([this] {
        m_writesStarted = true;
        if (m_result) m_result->writesStarted = true;
    });
    if (!m_slot->prepareSwitch(m_targetSlot, m_error)) {
        return failFrom(QStringLiteral("准备切槽失败。"));
    }
    report(58);
    if (!m_slot->executeSwitch(m_error)) return failFrom(QStringLiteral("切槽失败。"));
    report(68);
    if (m_result) m_result->writesStarted = m_writesStarted;
    return true;
}

bool FourthFlowRunner::writeAll(bool restore)
{
    log(QStringLiteral("写入只以整分区回读 SHA256 为准：传输确认（会话 INFO/ACK）不等于镜像回读"
                       "通过；回读不符立即停止后续写入与重启。"));
    status(QStringLiteral("开始写入；写盘阶段不可取消，任何回读不符都会立即停止。"));
    m_writesStarted = true;
    if (m_result) m_result->writesStarted = true;

    const qsizetype totalTargets = std::max<qsizetype>(1, m_targets.size());
    for (qsizetype index = 0; index < m_targets.size(); ++index) {
        const QString target = m_targets.at(index);
        status(restore
                   ? QStringLiteral("写入原版启动镜像 · %1 槽…").arg(slotUpper(target))
                   : QStringLiteral("刷入现场生成的 %1 · %2 槽…")
                         .arg(m_ctx.profile.label, slotUpper(target)));

        const QStringList parts = restore ? m_restorePlans.value(target).writtenParts
                                          : m_plans.value(target).writtenParts;
        const QHash<QString, QString> hashes = restore ? m_restorePlans.value(target).hashes
                                                       : m_plans.value(target).hashes;
        const QHash<QString, QString> paths = restore ? m_restorePlans.value(target).filePaths
                                                      : m_plans.value(target).filePaths;
        for (const QString& name : parts) {
            const swt::edl::PartitionInfo* info =
                requirePartition(name + QLatin1Char('_') + target);
            if (!info) return false;
            QByteArray data;
            if (!readWholeFile(paths.value(name), &data, m_error)) {
                return failFrom(QStringLiteral("读取生成镜像失败：%1").arg(name));
            }
            const quint64 expected = partitionBytes(*info);
            const bool exactSize = (name != QStringLiteral("vbmeta")) || !restore;
            if (static_cast<quint64>(data.size()) > expected
                || (exactSize && static_cast<quint64>(data.size()) != expected)) {
                return failWith(QStringLiteral("生成镜像与 GPT 长度不符：%1").arg(info->name));
            }
            if (sha256Hex(data) != hashes.value(name)) {
                return failWith(QStringLiteral("生成镜像在核验后发生变化：%1").arg(info->name));
            }
            QString ioError;
            const QString tag = QStringLiteral("root_%1_%2").arg(target, name);
            log(QStringLiteral("写入 %1（%2 字节）并整分区回读核对…").arg(info->name).arg(data.size()));
            if (!m_ctx.session->writePartitionVerified(*info, data, &ioError, tag)) {
                return failWith(QStringLiteral(
                                    "现场 Root 完整回读不符，停止后续写入和启动：%1%2")
                                    .arg(info->name,
                                         ioError.isEmpty()
                                             ? QString()
                                             : QStringLiteral("（%1）").arg(ioError)));
            }
            if (m_result) m_result->writtenHashes.insert(info->name, sha256Hex(data));
            report(68 + static_cast<int>(18 * (index + 1) / totalTargets));
        }
    }
    if (m_result) {
        m_result->imagesWritten = true;
        m_result->imagesVerified = true;
    }
    report(88);
    return true;
}

bool FourthFlowRunner::finish(bool installManager)
{
    const swt::edl::PartitionInfo* misc = requirePartition(QStringLiteral("misc"));
    if (!misc) return false;
    if (!clearAndroidBootFlags(m_ctx, *misc, m_error)) {
        return failFrom(QStringLiteral("清除 Recovery 启动标记失败。"));
    }
    report(92);
    status(QStringLiteral("已清除 Recovery 启动请求并请求进入 Android，等待系统与 ADB 授权%1")
               .arg(installManager ? QStringLiteral("后安装所选管理器。") : QStringLiteral("。")));
    if (!m_ctx.session->rebootToSystem(m_error)) {
        return failFrom(QStringLiteral("请求重启进入 Android 失败。"));
    }
    if (m_result) m_result->systemRequested = true;
    report(94);

    if (!waitForAndroidBoot(m_ctx, kAndroidBootTimeoutMs, m_error)) {
        return failFrom(QStringLiteral("等待 Android 启动失败。"));
    }
    report(98);
    if (installManager && m_ctx.profile.kind != RootManagerKind::None) {
        if (!installManagerApkForSlot(m_ctx, m_targetSlot, QString(), m_error)) {
            return failFrom(QStringLiteral("安装管理器失败。"));
        }
        report(100);
    }
    if (m_result) m_result->success = true;
    return true;
}

// ── 主流程 ──────────────────────────────────────────────────────────────────

bool FourthFlowRunner::runDynamic()
{
    if (!validateContext()) return false;
    if (!collectFacts(true)) return false;
    if (!connect()) return false;
    if (!readLayout()) return false;
    if (!readSameSystemCheck()) return false;

    for (const QString& target : m_targets) {
        if (!checkCancelled()) return false;
        status(QStringLiteral("现场提取 %1 槽启动镜像，核对 AVB…").arg(slotUpper(target)));
        QHash<QString, QByteArray> images;
        if (!readSlotImages(target, &images)) return false;
        if (!buildDynamicPlan(target, images)) return false;
        images.clear();
    }
    if (!writePlanArtifacts()) return false;
    if (!checkCancelled()) return false;
    if (!confirmPlans()) return false;
    if (!switchSlot()) return false;
    if (!writeAll(false)) return false;
    if (!finish(true)) return false;

    log(QStringLiteral("四代动态 Root 完成：已写入 %1；管理器 %2。")
            .arg(writtenSlotsText(m_ctx.request.slotTarget), m_ctx.profile.label));
    return true;
}

bool FourthFlowRunner::runRestore()
{
    if (!validateContext()) return false;
    if (!collectFacts(false)) return false;
    if (!connect()) return false;
    if (!readLayout()) return false;

    for (const QString& target : m_targets) {
        if (!checkCancelled()) return false;
        status(QStringLiteral("读取 %1 槽启动链，准备恢复原版…").arg(slotUpper(target)));
        QHash<QString, QByteArray> images;
        if (!readRestoreDeviceImages(target, &images)) return false;
        if (!buildRestorePlan(target, images)) return false;
        images.clear();
    }
    if (!writePlanArtifacts()) return false;
    if (!checkCancelled()) return false;
    if (!confirmPlans()) return false;
    if (!switchSlot()) return false;
    if (!writeAll(true)) return false;
    if (!finish(false)) return false;

    QString systemName;
    for (const QString& target : m_targets) {
        if (systemName.isEmpty()) systemName = m_restorePlans.value(target).systemName;
    }
    if (m_result && m_result->systemName.isEmpty()) m_result->systemName = systemName;
    log(QStringLiteral("四代恢复原版完成：已写入 %1%2。")
            .arg(writtenSlotsText(m_ctx.request.slotTarget),
                 systemName.isEmpty() ? QString()
                                      : QStringLiteral("（%1）").arg(systemName)));
    return true;
}

bool FourthFlowRunner::run(QString* error)
{
    QString localError;
    m_error = error ? error : &localError;
    return m_restore ? runRestore() : runDynamic();
}

// ── 公开入口 ────────────────────────────────────────────────────────────────

bool runFourthDynamicRoot(RootContext& ctx, QString* error)
{
    FourthFlowRunner runner(ctx, false);
    return runner.run(error);
}

bool runRestoreOriginal(RootContext& ctx, QString* error)
{
    FourthFlowRunner runner(ctx, true);
    return runner.run(error);
}

} // namespace kc::root
