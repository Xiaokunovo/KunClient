#include "kc/root/Y700Resources.h"

#include "kc/security/Digest.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QJsonValue>
#include <QStringList>

#include <cmath>
#include <utility>

namespace kc::root {
namespace {

// ─────────────────────────────────────────────────────────────────────────────
//  兼容回退清单（内嵌）
//
//  机器上装了原工具（%ProgramFiles%\Y700Remote）而 KunClient 没有随包
//  y700root\ 时，回退到原工具目录。原工具没有和我们同结构的 manifest.json
//  （它的清单在 dynamic_root_tools.json / gen5_resources.json /
//  wuji_resources.json 里），所以回退根一律用这份内嵌清单做 size + SHA256
//  基准，目录布局按原工具的 bin\... 做映射（见 absoluteResourcePath()）。
//
//  本文件的 files 数组是「原工具目录实际拥有的 51 个文件」的基线；随包
//  resources/y700root/manifest.json 是唯一权威，后续追加的仅随包文件
//  （例如 dynamic-root/dynamic_restore.json 等内嵌 JSON）只进 manifest.json，
//  不要求出现在这里。RootResourcesTest 会拿真实 manifest.json 做交叉校验：
//  两边共有的文件元数据必须一致，manifest 多出的条目只打印差异、不阻塞。
// ─────────────────────────────────────────────────────────────────────────────
const char kCompatManifest[] = R"KCMANIFEST(
    {"schema":1,"files":[
     {"path":"dynamic-root/aosp-test-avb.xml","size":3219,"sha256":"7fd927c893e0e1fd7c89d3ec6e9303b82ccec149cfd2480d4386f65452064811"},
     {"path":"dynamic-root/apatch.apk","size":6569091,"sha256":"f1986f9a9c3b2b2d5ca09aa6b9ef24226fef662f8faf5677ce1447ffcae68590"},
     {"path":"dynamic-root/kpimg","size":190816,"sha256":"8f472d389d00f11c2d34c7059e1df8d580b9cb7d8c9f99b70877801b52992e2a"},
     {"path":"dynamic-root/kptools.exe","size":772057,"sha256":"7f77e10da77d71ae27f5712482e984adc2a10f45f81aa3937c5c1ac17c56bcfd"},
     {"path":"dynamic-root/ksu.apk","size":13637206,"sha256":"b4a059ace71de2fa65cc7f12b1c58d55fc23ab25e057ee4230ce779742abe450"},
     {"path":"dynamic-root/ksu.ko","size":330664,"sha256":"e57ce23de951be6b0dee5030f6724322fed126aa4af71828994437bfb0bb61ad"},
     {"path":"dynamic-root/ksuinit","size":603008,"sha256":"365c66e5435a9ecdb3dbb23ceda2d9253568defeee3682af95220087094eff5d"},
     {"path":"dynamic-root/msys-2.0.dll","size":3367041,"sha256":"cfe7bd8e8b36b851bdf788b95dd2b2a0beec5ebf83b579fdec480445f5919545"},
     {"path":"dynamic-root/msys-z.dll","size":91648,"sha256":"f548bb1632160282c3853415182d695c655d0eb7c12aa42a0538161898694b6f"},
     {"path":"dynamic-root/suki.apk","size":14084162,"sha256":"4ca9810e6355fbff0bbe4bf5ce159808e64a40d85987a11894030cd990a6bdf3"},
     {"path":"dynamic-root/suki.ko","size":327520,"sha256":"fc57ff64d6e5a0c7dc05bc7f2d0f7b42bc830a4e3f7efd58fa306f05e86bb9c5"},
     {"path":"dynamic-root/sukiinit","size":607360,"sha256":"b49fff3252cdcd14bf80472becbd96c4f17028a632b364e8d455d335b94f1345"},
     {"path":"dynamic-root/test-abl.bin","size":1048576,"sha256":"c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a"},
     {"path":"dynamic-root/来源与许可.txt","size":503,"sha256":"a9f71b50bbd7aed44ddd1319d6c81189c44a93d9b98d27af1cd7fc1eca85619b"},
     {"path":"gen5-root/2.0.02.083/multi_image.mbn","size":12088,"sha256":"eee2e640631aca715335db325ef0c905f52378b03f6cd2bfddea135934cb388c"},
     {"path":"gen5-root/2.0.02.083/multi_image_qti.mbn","size":12088,"sha256":"a98c7ae167f5d0daf947dc707e3c3679ea438f30ea6ebc510edf15655a14d223"},
     {"path":"gen5-root/2.0.02.083/prog_firehose_ddr.elf","size":315384,"sha256":"85f3b1de0b957c073f7032f571ec70450357d4bb6cf95f2727018962b25850aa"},
     {"path":"gen5-root/2.0.02.083/qsahara_device_programmer.xml","size":564,"sha256":"433749ae084aa0f1b4016b29619b0b0c377d4b2cd22d8a48b423ca6d9cbc83ca"},
     {"path":"gen5-root/2.0.02.083/sequencer_ram.elf","size":4864,"sha256":"d7dc67ddd77332e558d14b7acb82bc42e1be66a07786403c96b655f46d019636"},
     {"path":"gen5-root/2.0.02.083/signed_firmware_soc_view.elf","size":203840,"sha256":"3a225237f38e3d75610ad2efff6f015bb4e7a7d4164488ec99c7dfbca3069404"},
     {"path":"gen5-root/2.0.02.083/tme_config.elf","size":43760,"sha256":"f9b6691bbf5826709c013a51010a011792e80ad725e678c39d9d87a86e0ffd5a"},
     {"path":"gen5-root/2.0.02.083/xbl_config_devprg.elf","size":180928,"sha256":"9ac2e9c73aed84364d9bd57ab4db1c125c4a3081b9af2e5abba03a2de664cbf6"},
     {"path":"gen5-root/2.0.02.083/xbl_sc.elf","size":1174496,"sha256":"2507784efd8d7a99fb2834378d0e9a9aa2d53b17b998ea11c7d263480a653da4"},
     {"path":"gen5-root/2.0.11.043/multi_image.mbn","size":12088,"sha256":"9dd679f3b38e59af6a7e22598ed85a1918cad41a0af84eac2c33e1b02d6166f8"},
     {"path":"gen5-root/2.0.11.043/multi_image_qti.mbn","size":12088,"sha256":"a98c7ae167f5d0daf947dc707e3c3679ea438f30ea6ebc510edf15655a14d223"},
     {"path":"gen5-root/2.0.11.043/prog_firehose_ddr.elf","size":315384,"sha256":"109338f05b2597b1238f8b724f400f6753a393f6d84c5c534ff36294bbc2da3e"},
     {"path":"gen5-root/2.0.11.043/qsahara_device_programmer.xml","size":564,"sha256":"433749ae084aa0f1b4016b29619b0b0c377d4b2cd22d8a48b423ca6d9cbc83ca"},
     {"path":"gen5-root/2.0.11.043/sequencer_ram.elf","size":4864,"sha256":"d7dc67ddd77332e558d14b7acb82bc42e1be66a07786403c96b655f46d019636"},
     {"path":"gen5-root/2.0.11.043/signed_firmware_soc_view.elf","size":203840,"sha256":"dbfdf2602cadb02fe8272abbce55f3f804ad1e98a8481586bf40fa1cbe2960e3"},
     {"path":"gen5-root/2.0.11.043/tme_config.elf","size":43760,"sha256":"91f17966306617d1a47336ada238865d4faea014a12edc92f08ea79a773e667a"},
     {"path":"gen5-root/2.0.11.043/xbl_config_devprg.elf","size":180928,"sha256":"199e60752d9f0db398bbc3524839a627f3ae32ab47fb58b90df124b3e0affbbb"},
     {"path":"gen5-root/2.0.11.043/xbl_sc.elf","size":1174496,"sha256":"5d277384cac8fb1512562028ca30c67b2314810ad26b2546a6c8653119a056d4"},
     {"path":"gen5-root/efisp.efi","size":819200,"sha256":"efaee06c95adb8fbd0539c646847ada01959339851d33cc1acfdb54e617687d4"},
     {"path":"gen5-root/ksu-android16-6.12.ko","size":404928,"sha256":"7e25d68419d08535d35e3630d9f0ff1a08e97a7026d36e878991eecb13554d9f"},
     {"path":"gen5-root/suki-android16-6.12.ko","size":390480,"sha256":"0410c3b9112e9930f6434cdc4a6c354af1636e6fa0a948b063fd42706609046f"},
     {"path":"licenses/7zip_license.txt","size":6031,"sha256":"3a184aa13dc8ad30734e28ff901b478ccbcb5b41be52427a5e7609c8fd9e5ddb"},
     {"path":"licenses/KernelSU_GPL-2.0.txt","size":35149,"sha256":"3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986"},
     {"path":"loader.melf","size":1697740,"sha256":"18536b406f8cffac80de9dc9d6ac4bb8b075c5812e8a869b0f11f732ea0f27cd"},
     {"path":"wuji-root/abl.img","size":1048576,"sha256":"8c23d4fdca37a9e49f01721242564176dd245fc286a02ae49083c6cdda7a2a7b"},
     {"path":"wuji-root/efisp.efi","size":200704,"sha256":"be36de1232a1f57863de68b6f4f4ed3259513db6c80db96691898f83238b6239"},
     {"path":"wuji-root/ksu-android16-6.12.ko","size":404928,"sha256":"7e25d68419d08535d35e3630d9f0ff1a08e97a7026d36e878991eecb13554d9f"},
     {"path":"wuji-root/multi_image.mbn","size":12088,"sha256":"895989f0c14e56905fa44e94264936474dcf01575b6853a48f10d1e5c3f62396"},
     {"path":"wuji-root/multi_image_qti.mbn","size":12088,"sha256":"a98c7ae167f5d0daf947dc707e3c3679ea438f30ea6ebc510edf15655a14d223"},
     {"path":"wuji-root/prog_firehose_ddr.elf","size":315384,"sha256":"1bde8d021431e40a25ce518b258933abba19262c7c382235db035000e2d521cc"},
     {"path":"wuji-root/qsahara_device_programmer.xml","size":564,"sha256":"433749ae084aa0f1b4016b29619b0b0c377d4b2cd22d8a48b423ca6d9cbc83ca"},
     {"path":"wuji-root/sequencer_ram.elf","size":4864,"sha256":"d7dc67ddd77332e558d14b7acb82bc42e1be66a07786403c96b655f46d019636"},
     {"path":"wuji-root/signed_firmware_soc_view.elf","size":203840,"sha256":"1afac0cae6a5fbe03b1f033d82d49b67b34b41556f26b370c4863b93b0e42c6b"},
     {"path":"wuji-root/suki-android16-6.12.ko","size":390480,"sha256":"0410c3b9112e9930f6434cdc4a6c354af1636e6fa0a948b063fd42706609046f"},
     {"path":"wuji-root/tme_config.elf","size":43760,"sha256":"051127cebd9def6a7f9160f86fcd561a875b33904c09a83dcec16287786371fa"},
     {"path":"wuji-root/xbl_config_devprg.elf","size":185100,"sha256":"6ca168de7319e7cff3ac0cf02ad940e8c8fc7e03144ac59c9f05fad27e1cb66b"},
     {"path":"wuji-root/xbl_sc.elf","size":1182688,"sha256":"138dcf8943db0e75835544eac05a4c0dfd0b29dd385c5f6e6132c4b892236239"}
    ]}
)KCMANIFEST";

constexpr qint64 kMaxManifestBytes = 1024 * 1024;   // 清单很小，1 MiB 足够防呆
constexpr int kMaxManifestEntries = 4096;
constexpr int kMaxRelativePathLength = 1024;
constexpr int kMaxRelativePathSegments = 32;
constexpr qint64 kMaxSizeValue = 9'007'199'254'740'992;   // 2^53，JSON 数字可精确表示

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

QString joinPath(const QString& base, const QString& relative)
{
    return base + QLatin1Char('/') + relative;
}

QString manifestPathOf(const QString& root)
{
    return joinPath(root, QStringLiteral("manifest.json"));
}

bool hasManifest(const QString& root)
{
    return QFileInfo(manifestPathOf(root)).isFile();
}

/// 原工具安装目录的识别特征：根目录有 loader.melf，且 bin\ 下有任一资源目录。
bool looksLikeOriginalTool(const QString& root)
{
    if (!QFileInfo(joinPath(root, QStringLiteral("loader.melf"))).isFile()) return false;
    return QFileInfo(joinPath(root, QStringLiteral("bin/dynamic-root"))).isDir()
        || QFileInfo(joinPath(root, QStringLiteral("bin/gen5-root"))).isDir()
        || QFileInfo(joinPath(root, QStringLiteral("bin/wuji-root"))).isDir();
}

bool isSha256Hex(const QString& value)
{
    if (value.size() != 64) return false;
    for (const QChar ch : value) {
        const ushort code = ch.unicode();
        const bool digit = code >= u'0' && code <= u'9';
        const bool lower = code >= u'a' && code <= u'f';
        const bool upper = code >= u'A' && code <= u'F';
        if (!digit && !lower && !upper) return false;
    }
    return true;
}

/// 规范化并校验「资源根目录下的相对路径」。
/// 返回空串表示路径非法（绝对路径、..、空段、Windows 非法字符等）。
QString normalizeRelativePath(const QString& raw)
{
    if (raw.isEmpty() || raw.size() > kMaxRelativePathLength) return {};

    QString path = raw;
    path.replace(QLatin1Char('\\'), QLatin1Char('/'));
    if (path.startsWith(QLatin1Char('/'))) return {};            // 绝对路径
    if (path.size() >= 2 && path.at(1) == QLatin1Char(':')) return {};   // 盘符 / ADS

    const QStringList segments = path.split(QLatin1Char('/'));
    if (segments.size() > kMaxRelativePathSegments) return {};
    for (const QString& segment : segments) {
        if (segment.isEmpty()) return {};
        if (segment == QStringLiteral(".") || segment == QStringLiteral("..")) return {};
        if (segment != segment.trimmed()) return {};             // 首尾空白（含末尾空格）
        if (segment.endsWith(QLatin1Char('.'))) return {};       // Windows 会吞掉末尾的点
        for (const QChar ch : segment) {
            const ushort code = ch.unicode();
            if (code < 0x20 || code == 0x7f) return {};
            if (code == u':' || code == u'"' || code == u'<' || code == u'>'
                || code == u'|' || code == u'?' || code == u'*' || code == u'/') {
                return {};
            }
        }
    }
    return segments.join(QLatin1Char('/'));
}

/// 清单相对路径 → 实际绝对路径。
/// 普通随包目录：<root>/<rel>；原工具兼容根：三套资源在 bin\ 下。
QString absoluteResourcePath(const QString& root, const QString& relative)
{
    if (!hasManifest(root)) {
        const QString first = relative.section(QLatin1Char('/'), 0, 0);
        if (first == QStringLiteral("dynamic-root") || first == QStringLiteral("gen5-root")
            || first == QStringLiteral("wuji-root")) {
            return joinPath(root, QStringLiteral("bin/") + relative);
        }
    }
    return joinPath(root, relative);
}

bool parseManifest(const QByteArray& json, const QString& sourceLabel,
                   QHash<QString, ResourceEntry>* out, QString* error)
{
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(json, &parseError);
    if (parseError.error != QJsonParseError::NoError) {
        return fail(error, QStringLiteral("Root 资源清单格式无效：%1（%2，偏移 %3）")
                               .arg(sourceLabel, parseError.errorString())
                               .arg(parseError.offset));
    }
    if (!document.isObject()) {
        return fail(error, QStringLiteral("Root 资源清单格式无效：%1（根节点不是对象）").arg(sourceLabel));
    }

    const QJsonObject root = document.object();
    const QJsonValue schemaValue = root.value(QStringLiteral("schema"));
    if (!schemaValue.isDouble() || schemaValue.toDouble() != 1.0) {
        return fail(error, QStringLiteral("Root 资源清单版本不受支持（需要 schema=1）：%1").arg(sourceLabel));
    }

    const QJsonValue filesValue = root.value(QStringLiteral("files"));
    if (!filesValue.isArray()) {
        return fail(error, QStringLiteral("Root 资源清单缺少 files 数组：%1").arg(sourceLabel));
    }
    const QJsonArray files = filesValue.toArray();
    if (files.isEmpty()) {
        return fail(error, QStringLiteral("Root 资源清单为空：%1").arg(sourceLabel));
    }
    if (files.size() > kMaxManifestEntries) {
        return fail(error, QStringLiteral("Root 资源清单条目过多（上限 %1）：%2")
                               .arg(kMaxManifestEntries)
                               .arg(sourceLabel));
    }

    QHash<QString, ResourceEntry> parsed;
    parsed.reserve(static_cast<int>(files.size()));
    for (qsizetype index = 0; index < files.size(); ++index) {
        const int itemNumber = static_cast<int>(index) + 1;
        const QJsonValue itemValue = files.at(index);
        if (!itemValue.isObject()) {
            return fail(error, QStringLiteral("Root 资源清单条目无效（第 %1 项）：%2")
                                   .arg(QString::number(itemNumber), sourceLabel));
        }
        const QJsonObject item = itemValue.toObject();

        const QJsonValue pathValue = item.value(QStringLiteral("path"));
        if (!pathValue.isString()) {
            return fail(error, QStringLiteral("Root 资源清单条目无效（第 %1 项：path 不是字符串）：%2")
                                   .arg(QString::number(itemNumber), sourceLabel));
        }
        const QString rawPath = pathValue.toString();
        const QString relative = normalizeRelativePath(rawPath);
        if (relative.isEmpty()) {
            return fail(error, QStringLiteral("Root 资源清单路径无效（第 %1 项）：%2")
                                   .arg(QString::number(itemNumber), rawPath));
        }

        const QJsonValue sizeValue = item.value(QStringLiteral("size"));
        const double sizeNumber = sizeValue.isDouble() ? sizeValue.toDouble() : -1.0;
        if (!(sizeNumber > 0.0) || sizeNumber != std::floor(sizeNumber) || sizeNumber > static_cast<double>(kMaxSizeValue)) {
            return fail(error, QStringLiteral("Root 资源清单条目无效（第 %1 项：size 非法）：%2")
                                   .arg(QString::number(itemNumber), relative));
        }

        const QJsonValue shaValue = item.value(QStringLiteral("sha256"));
        if (!shaValue.isString() || !isSha256Hex(shaValue.toString())) {
            return fail(error, QStringLiteral("Root 资源清单条目无效（第 %1 项：sha256 非法）：%2")
                                   .arg(QString::number(itemNumber), relative));
        }

        if (parsed.contains(relative)) {
            return fail(error, QStringLiteral("Root 资源清单条目重复：%1").arg(relative));
        }

        ResourceEntry entry;
        entry.path = relative;
        entry.size = static_cast<qint64>(sizeNumber);
        entry.sha256 = shaValue.toString().toLower();
        parsed.insert(relative, entry);
    }

    *out = std::move(parsed);
    return true;
}

} // namespace

// ─────────────────────────────────────────────────────────────────────────────
//  根目录解析
// ─────────────────────────────────────────────────────────────────────────────

QStringList Y700Resources::candidateRoots()
{
    QStringList candidates;

    const auto addCandidate = [&candidates](const QString& directory) {
        if (directory.isEmpty()) return;
        const QFileInfo info(directory);
        if (!info.isDir()) return;                     // 只列真实存在的目录，UI 直接可用
        const QString cleaned = QDir::cleanPath(info.absoluteFilePath());
        for (const QString& existing : candidates) {
            if (existing.compare(cleaned, Qt::CaseInsensitive) == 0) return;
        }
        candidates.append(cleaned);
    };

    const QString applicationDir = QCoreApplication::applicationDirPath();
    if (!applicationDir.isEmpty()) {
        addCandidate(joinPath(applicationDir, QStringLiteral("y700root")));
        addCandidate(joinPath(applicationDir, QStringLiteral("resources/y700root")));
    }

    // 兼容回退：机器上装了原工具、但没有随包资源时，直接用原工具目录
    // （布局为 bin\dynamic-root / bin\gen5-root / bin\wuji-root，loader.melf 在根）。
    const QString programFiles = qEnvironmentVariable("ProgramFiles");
    if (!programFiles.isEmpty()) {
        addCandidate(joinPath(programFiles, QStringLiteral("Y700Remote")));
    }

    return candidates;
}

QString Y700Resources::defaultRoot()
{
    const QStringList candidates = candidateRoots();
    for (const QString& candidate : candidates) {
        if (hasManifest(candidate) || looksLikeOriginalTool(candidate)) return candidate;
    }
    return {};
}

// ─────────────────────────────────────────────────────────────────────────────
//  清单加载
// ─────────────────────────────────────────────────────────────────────────────

bool Y700Resources::load(const QString& rootDir, QString* error)
{
    m_root.clear();
    m_entries.clear();
    m_verified.clear();
    if (error) error->clear();

    const QString requested = rootDir.trimmed();
    if (requested.isEmpty()) {
        return fail(error, QStringLiteral("Root 资源目录为空。"));
    }

    const QFileInfo rootInfo(requested);
    if (!rootInfo.isDir()) {
        return fail(error, QStringLiteral("Root 资源目录不存在：%1").arg(requested));
    }
    const QString root = QDir::cleanPath(rootInfo.absoluteFilePath());
    const QString manifestPath = manifestPathOf(root);

    QByteArray json;
    QString sourceLabel = manifestPath;
    if (QFileInfo(manifestPath).isFile()) {
        QFile file(manifestPath);
        if (!file.open(QIODevice::ReadOnly)) {
            return fail(error, QStringLiteral("无法读取 Root 资源清单：%1（%2）")
                                   .arg(manifestPath, file.errorString()));
        }
        const qint64 size = file.size();
        if (size <= 0 || size > kMaxManifestBytes) {
            return fail(error, QStringLiteral("Root 资源清单大小无效：%1（%2 字节）")
                                   .arg(manifestPath)
                                   .arg(size));
        }
        json = file.readAll();
        if (json.size() != static_cast<int>(size)) {
            return fail(error, QStringLiteral("无法完整读取 Root 资源清单：%1").arg(manifestPath));
        }
    } else if (looksLikeOriginalTool(root)) {
        // 兼容回退根：没有同结构 manifest.json，用内嵌清单做校验基准。
        json = QByteArray(kCompatManifest);
        sourceLabel = QStringLiteral("兼容回退清单（原工具目录：%1）").arg(root);
    } else {
        return fail(error, QStringLiteral("未找到 Root 资源清单：%1").arg(manifestPath));
    }

    QHash<QString, ResourceEntry> entries;
    if (!parseManifest(json, sourceLabel, &entries, error)) return false;

    m_root = root;
    m_entries = std::move(entries);
    return true;
}

bool Y700Resources::loadDefault(QString* error)
{
    if (error) error->clear();
    const QStringList candidates = candidateRoots();
    QStringList details;
    for (const QString& candidate : candidates) {
        QString loadError;
        if (load(candidate, &loadError)) return true;
        details.append(QStringLiteral("%1：%2").arg(candidate, loadError));
    }

    if (details.isEmpty()) {
        if (error) *error = QStringLiteral("未找到可用的 Root 资源目录。");
    } else if (error) {
        *error = QStringLiteral("未找到可用的 Root 资源目录。已尝试 %1 个候选：%2")
                     .arg(details.size())
                     .arg(details.join(QStringLiteral("；")));
    }
    return false;
}

// ─────────────────────────────────────────────────────────────────────────────
//  查询 / 解析校验
// ─────────────────────────────────────────────────────────────────────────────

bool Y700Resources::contains(const QString& relativePath) const
{
    return entry(relativePath) != nullptr;
}

const ResourceEntry* Y700Resources::entry(const QString& relativePath) const
{
    const QString relative = normalizeRelativePath(relativePath);
    if (relative.isEmpty()) return nullptr;
    const auto it = m_entries.constFind(relative);
    if (it == m_entries.constEnd()) return nullptr;
    return &it.value();
}

QString Y700Resources::resolve(const QString& relativePath, QString* error)
{
    if (error) error->clear();
    if (!loaded()) {
        if (error) *error = QStringLiteral("Root 资源尚未加载。");
        return {};
    }

    const QString relative = normalizeRelativePath(relativePath);
    if (relative.isEmpty()) {
        if (error) *error = QStringLiteral("Root 资源路径无效：%1").arg(relativePath);
        return {};
    }

    const auto it = m_entries.constFind(relative);
    if (it == m_entries.constEnd()) {
        if (error) *error = QStringLiteral("Root 资源缺失：%1").arg(relative);
        return {};
    }

    const QString absolute = absoluteResourcePath(m_root, relative);
    if (m_verified.value(relative, false)) return absolute;   // 已校验通过，直接复用

    const QFileInfo info(absolute);
    if (!info.exists() || !info.isFile()) {
        if (error) *error = QStringLiteral("Root 资源缺失：%1").arg(relative);
        return {};
    }
    if (info.size() != it->size) {
        if (error) *error = QStringLiteral("Root 资源校验失败：%1（size 或 SHA256 不符）").arg(relative);
        return {};
    }

    QString hashError;
    const QString digest = kc::crypto::hashFile(absolute, kc::crypto::HashAlgo::Sha256, &hashError);
    if (digest.isEmpty() || digest.compare(it->sha256, Qt::CaseInsensitive) != 0) {
        if (error) *error = QStringLiteral("Root 资源校验失败：%1（size 或 SHA256 不符）").arg(relative);
        return {};
    }

    m_verified.insert(relative, true);
    return absolute;
}

bool Y700Resources::verifyAll(QStringList* failures,
                              const std::function<void(int, int)>& progress)
{
    if (failures) failures->clear();
    if (!loaded()) {
        if (failures) failures->append(QStringLiteral("Root 资源尚未加载。"));
        return false;
    }

    QStringList paths = m_entries.keys();
    paths.sort();                             // QHash 无序；排序保证失败顺序可复现
    const int total = paths.size();
    int done = 0;
    bool allVerified = true;
    for (const QString& relative : paths) {
        QString resolveError;
        if (resolve(relative, &resolveError).isEmpty()) {
            allVerified = false;
            if (failures) failures->append(resolveError);
        }
        ++done;
        if (progress) progress(done, total);
    }
    return allVerified;
}

void Y700Resources::clearCache()
{
    m_verified.clear();
}

// ─────────────────────────────────────────────────────────────────────────────
//  管理器资产映射（SPEC-SUPPORT §2.2 / §2.3 / §2.6）
// ─────────────────────────────────────────────────────────────────────────────

bool Y700Resources::resolveManagerAssets(Y700Model model, RootManagerKind manager,
                                         RootManagerProfile* out, QString* error)
{
    if (error) error->clear();
    if (!out) {
        if (error) *error = QStringLiteral("管理器信息输出为空。");
        return false;
    }
    *out = RootManagerProfile{};

    if (!loaded()) {
        if (error) *error = QStringLiteral("Root 资源尚未加载，不能解析管理器资产。");
        return false;
    }
    if (model == Y700Model::Unknown) {
        if (error) *error = QStringLiteral("未选择支持的机型。");
        return false;
    }
    if (manager == RootManagerKind::None) {
        if (error) *error = QStringLiteral("未选择支持的管理器。");
        return false;
    }

    const bool fourth = (model == Y700Model::Fourth);
    const bool gen5 = (model == Y700Model::Gen5);

    RootManagerProfile profile;
    profile.kind = manager;

    // 三代管理器的 label / 包名 / versionCode 是同一套硬编码值（SPEC-SUPPORT §2.2），
    // 五代/无极只换 ko 所在目录（§2.3）。四代 APatch 的 auth_mode
    // （"official-signature-uid"）RootManagerProfile 没有对应字段，由 flow 层按 kind 处理。
    // 逐个 resolve（顺序固定：init → ko → apk → kpimg → kptools），失败即中止；
    // 出错文案直接用 resolve() 的“缺失/校验失败”，保证 UI 看到的是具体文件。
    const auto addAsset = [&](const QString& relative, QString& destination) {
        QString resolveError;
        const QString absolute = resolve(relative, &resolveError);
        if (absolute.isEmpty()) {
            if (error) *error = resolveError;
            return false;
        }
        destination = absolute;
        return true;
    };

    switch (manager) {
    case RootManagerKind::KernelSU: {
        // 管理器 APK / init 三代通用来自 bin\dynamic-root；ko 按机型目录取。
        profile.id = fourth ? QStringLiteral("dynamic_ksu")
                     : gen5 ? QStringLiteral("gen5_ksu")
                            : QStringLiteral("wuji_ksu");
        profile.label = QStringLiteral("KernelSU 3.3.1 · LKM");
        profile.packageName = QStringLiteral("me.weishu.kernelsu");
        profile.mode = QStringLiteral("LKM");
        profile.versionName = QStringLiteral("3.3.1");
        profile.versionCode = 32680;

        if (!addAsset(QStringLiteral("dynamic-root/ksuinit"), profile.initLoaderPath)) return false;
        if (fourth) {
            if (!addAsset(QStringLiteral("dynamic-root/ksu.ko"), profile.modulePath)) return false;
        } else if (gen5) {
            if (!addAsset(QStringLiteral("gen5-root/ksu-android16-6.12.ko"), profile.modulePath)) return false;
        } else {
            if (!addAsset(QStringLiteral("wuji-root/ksu-android16-6.12.ko"), profile.modulePath)) return false;
        }
        if (!addAsset(QStringLiteral("dynamic-root/ksu.apk"), profile.apkPath)) return false;
        break;
    }
    case RootManagerKind::SukiSU: {
        profile.id = fourth ? QStringLiteral("dynamic_suki")
                     : gen5 ? QStringLiteral("gen5_suki")
                            : QStringLiteral("wuji_suki");
        profile.label = QStringLiteral("SukiSU 4.2.0 · LKM");
        profile.packageName = QStringLiteral("com.sukisu.ultra");
        profile.mode = QStringLiteral("LKM");
        profile.versionName = QStringLiteral("4.2.0");
        profile.versionCode = 40900;

        if (!addAsset(QStringLiteral("dynamic-root/sukiinit"), profile.initLoaderPath)) return false;
        if (fourth) {
            if (!addAsset(QStringLiteral("dynamic-root/suki.ko"), profile.modulePath)) return false;
        } else if (gen5) {
            if (!addAsset(QStringLiteral("gen5-root/suki-android16-6.12.ko"), profile.modulePath)) return false;
        } else {
            if (!addAsset(QStringLiteral("wuji-root/suki-android16-6.12.ko"), profile.modulePath)) return false;
        }
        if (!addAsset(QStringLiteral("dynamic-root/suki.apk"), profile.apkPath)) return false;
        break;
    }
    case RootManagerKind::APatch: {
        if (gen5) {
            if (error) {
                *error = QStringLiteral("五代 android16-6.12 先提供 KernelSU 与 SukiSU LKM；"
                                        "APatch 当前配套内核修补尚未核验，未进入9008。");
            }
            return false;
        }
        if (!fourth) {   // 无极
            if (error) {
                *error = QStringLiteral("无极目前支持配套 KernelSU / SukiSU LKM；"
                                        "APatch 尚未核验，未请求进入9008。");
            }
            return false;
        }

        // 四代动态 APatch：kptools 打原内核补丁 + kpimg 补丁镜像 + 管理器 APK。
        profile.id = QStringLiteral("dynamic_apatch");
        profile.label = QStringLiteral("APatch 11224");
        profile.packageName = QStringLiteral("me.bmax.apatch");
        profile.mode = QStringLiteral("APatch");
        profile.versionName = QStringLiteral("11224");
        profile.versionCode = 11224;

        if (!addAsset(QStringLiteral("dynamic-root/apatch.apk"), profile.apkPath)) return false;
        if (!addAsset(QStringLiteral("dynamic-root/kpimg"), profile.kpimgPath)) return false;
        if (!addAsset(QStringLiteral("dynamic-root/kptools.exe"), profile.kptoolsPath)) return false;
        break;
    }
    case RootManagerKind::None:
    default:
        if (error) *error = QStringLiteral("未选择支持的管理器。");
        return false;
    }

    *out = profile;
    return true;
}

} // namespace kc::root
