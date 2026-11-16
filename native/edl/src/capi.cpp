// swt::edl native C ABI —— WinUI 端 P/Invoke 消费。
#include "edl/capi.h"

#include "edl/SerialTransport.h"
#include "edl/SaharaClient.h"
#include "edl/FirehoseClient.h"
#include "edl/GptParser.h"
#include "edl/compatfs.h"
#include "edl/qtcompat.h"
#include "edl/types.h"
#include "edl/OplusVipSession.h"
#include "edl/SystemVersionReader.h"
#include "edl/FlashXml.h"
#include "edl/RawProgramParser.h"

#include <cstring>
#include <string>
#include <vector>
#include <atomic>
#include <memory>
#include <cmath>
#include <sstream>
#include <cstdio>

namespace {

thread_local std::string gLastError;

// 内存读取设备：从 const uint8_t* 提供 QIODevice 读
using namespace swt::edl;

struct QMemReadDevice : public QIODevice
{
    const uint8_t* data = nullptr;
    size_t size = 0;
    size_t offset = 0;
    bool open(swt::edl::QIODevice::OpenModeFlag) { return true; }
    bool isReadable() const override { return true; }
    swt::edl::QByteArray readAll() override
    {
        swt::edl::QByteArray r;
        r.assign(data, size);
        return r;
    }
    swt::edl::QByteArray read(swt::edl::qint64 maxSize) override
    {
        if (offset >= size) return {};
        size_t toCopy = std::min<size_t>((size_t)maxSize, size - offset);
        swt::edl::QByteArray r;
        r.assign(data + offset, toCopy);
        offset += toCopy;
        return r;
    }
};

// 句柄
struct KcvEdl {
    swt::edl::SerialTransport transport;
    KcvCancelCallback cancelCb = nullptr;
    void* cancelUser = nullptr;
    std::atomic_bool cancelFlag{false};
    std::unique_ptr<swt::edl::FirehoseClient> firehose;
    swt::edl::DeviceInfo saharaIdentity;   // Sahara 上传后缓存的身份信息
};

void setLastError(const std::string& s) { gLastError = s; }

// JSON 字符串值转义（可用于写出到 char* 缓冲区）
std::string jsonEsc(const std::string& s)
{
    std::string out;
    out.reserve(s.size() + 8);
    for (char c : s) {
        switch (c) {
            case '"':  out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n";  break;
            case '\r': out += "\\r";  break;
            case '\t': out += "\\t";  break;
            default:
                if (static_cast<unsigned char>(c) < 0x20) { char tmp[8]; std::snprintf(tmp, sizeof(tmp), "\\u%04x", c); out += tmp; }
                else out += c;
        }
    }
    return out;
}

swt::edl::LogCallback makeLog(KcvLogCallback cb, void* user)
{
    if (!cb) return swt::edl::LogCallback{};
    return [cb, user](const std::string& msg) { cb(msg.c_str(), user); };
}

swt::edl::ProgressCallback makeProgress(KcvProgressCallback cb, void* user)
{
    if (!cb) return swt::edl::ProgressCallback{};
    return [cb, user](uint64_t transferred, uint64_t total) { cb(transferred, total, user); };
}

} // namespace

// ─── 版本 / 错误 ────────────────────────────────────────────────────────

void kcv_edl_version(char* buf, size_t bufSize)
{
    if (!buf || bufSize == 0) return;
    const char* v = "1.0.0";
    std::strncpy(buf, v, bufSize - 1);
    buf[bufSize - 1] = '\0';
}

void kcv_edl_last_error(char* buf, size_t bufSize)
{
    if (!buf || bufSize == 0) return;
    std::strncpy(buf, gLastError.c_str(), bufSize - 1);
    buf[bufSize - 1] = '\0';
}

// ─── 连接 / 关闭 ────────────────────────────────────────────────────────

intptr_t kcv_edl_connect(const char* portName, KcvCancelCallback cancelCb, void* cancelUser)
{
    auto* h = new (std::nothrow) KcvEdl{};
    if (!h) { setLastError("out of memory"); return 0; }
    h->cancelCb = cancelCb;
    h->cancelUser = cancelUser;

    std::string err;
    if (!h->transport.open(portName ? portName : "", &err)) {
        setLastError(err);
        delete h;
        return 0;
    }
    if (h->cancelCb && h->cancelCb(h->cancelUser)) {
        setLastError("cancelled");
        delete h;
        return 0;
    }
    return reinterpret_cast<intptr_t>(h);
}

void kcv_edl_close(intptr_t handlePtr)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h) return;
    h->transport.close();
    delete h;
}

// ─── Sahara（上传编程器 + 身份）────────────────────────────────────────

int32_t kcv_edl_sahara_upload_programmer(
    intptr_t handlePtr, const char* programmerPath, int32_t queryIdentity,
    KcvLogCallback logCb, void* logUser)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h) { setLastError("bad handle"); return 0; }
    if (!programmerPath || !programmerPath[0]) { setLastError("empty programmer path"); return 0; }

    swt::edl::LogCallback log = makeLog(logCb, logUser);
    swt::edl::ProgressCallback progress = makeProgress(nullptr, nullptr);

    std::atomic_bool cancelled{false};
    if (h->cancelCb) cancelled = h->cancelCb(h->cancelUser) != 0;

    swt::edl::SaharaClient client(h->transport, cancelled, log, progress);
    swt::edl::DeviceInfo info;
    std::string err;
    if (!client.uploadProgrammer(programmerPath, &info, queryIdentity != 0, &err, nullptr)) {
        setLastError(err);
        return 0;
    }
    h->saharaIdentity = std::move(info);
    setLastError({});
    return 1;
}

// ─── OPPO VIP（discover / init）─────────────────────────────────────────
// discoverPackage：扫描 directory（非递归按 sibling；recursive=1 会再递归查一层）
// 找到 VIP 包就返回 1，并把 JSON 写进 outJson：{"programmer","digest","signature","candidates":[]}
int32_t kcv_edl_oplus_vip_discover(const char* directory, const char* storage,
                                   const char* preferredProgrammerPath, int32_t recursive,
                                   char* outJson, size_t outJsonSize)
{
    if (!directory || !directory[0]) { setLastError("empty directory"); return 0; }
    if (!outJson || outJsonSize == 0) { setLastError("json output buffer required"); return 0; }

    swt::edl::StorageType stype = swt::edl::StorageType::Ufs;
    if (storage && std::string_view(storage) == "emmc") stype = swt::edl::StorageType::Emmc;

    swt::edl::OplusVipPackage pkg;
    std::string err;
    const bool found = swt::edl::OplusVipSession::discoverPackage(
        swt::edl::QString(directory), stype, &pkg, &err, recursive != 0,
        swt::edl::QString(preferredProgrammerPath ? preferredProgrammerPath : ""));
    if (!found) { setLastError(err.empty() ? "not a VIP package" : err); outJson[0] = '\0'; return 0; }

    auto esc = [](const std::string& s) { return jsonEsc(s); };

    std::ostringstream oss;
    oss << "{\"programmer\":\"" << esc(pkg.programmerPath.toStdString()) << "\","
        << "\"digest\":\""    << esc(pkg.digestPath.toStdString())  << "\","
        << "\"signature\":\"" << esc(pkg.signaturePath.toStdString()) << "\","
        << "\"candidates\":[";
    for (size_t i = 0; i < pkg.programmerCandidates.size(); ++i) {
        if (i > 0) oss << ',';
        oss << "\"" << esc(pkg.programmerCandidates[i].toStdString()) << "\"";
    }
    oss << "]}";
    const std::string json = oss.str();
    std::strncpy(outJson, json.c_str(), outJsonSize - 1);
    outJson[outJsonSize - 1] = '\0';
    setLastError({});
    return 1;
}

// initializeOplusVip：Digest→Verify→Sign→SHA-256→Configure 五步握手
int32_t kcv_edl_oplus_vip_init(intptr_t handlePtr, const char* digestPath, const char* signaturePath,
                               const char* storage, KcvLogCallback logCb, void* logUser,
                               KcvProgressCallback progressCb, void* progressUser)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h) { setLastError("bad handle"); return 0; }
    if (!digestPath || !digestPath[0] || !signaturePath || !signaturePath[0]) {
        setLastError("digest/signature path required");
        return 0;
    }

    swt::edl::StorageType stype = swt::edl::StorageType::Ufs;
    if (storage && std::string_view(storage) == "emmc") stype = swt::edl::StorageType::Emmc;

    LogCallback log = makeLog(logCb, logUser);
    ProgressCallback progress = makeProgress(progressCb, progressUser);
    if (!h->firehose) {
        h->cancelFlag.store(false);
        h->firehose = std::make_unique<swt::edl::FirehoseClient>(h->transport, h->cancelFlag, log, progress);
    } else {
        h->firehose->setProgressCallback(progress);
    }

    std::string err;
    const bool ok = h->firehose->initializeOplusVip(
        swt::edl::QString(digestPath), swt::edl::QString(signaturePath), stype, &err);
    if (!ok) { setLastError(err); return 0; }
    setLastError({});
    return 1;
}

// ─── 系统版本读取（super / system → build.prop）───────────────────────────
// 通过 Firehose readToByteArray 做定向块读取，交给 SystemVersionReader（EXT4/EROFS + Dynamic Super）解析。
// useSuper=1 → readSuper（超分区动态元数据）；useSuper=0 → readPhysical（物理 system_a 等）。
// 成功时 outJson 写入版本信息 JSON 字符串。
int32_t kcv_edl_system_version(intptr_t handlePtr, uint32_t lun,
                               uint64_t partitionStartSector, uint64_t partitionBytes,
                               uint16_t sectorSize, int32_t useSuper,
                               KcvLogCallback logCb, void* logUser,
                               char* outJson, size_t outJsonSize)
{
    if (!outJson || outJsonSize == 0) { setLastError("json output buffer required"); return 0; }
    outJson[0] = '\0';
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h || !h->firehose) { setLastError("firehose not initialized"); return 0; }
    if (partitionBytes == 0 || sectorSize == 0) { setLastError("bad partition geometry"); return 0; }

    LogCallback log = makeLog(logCb, logUser);

    PartitionByteReader reader = [h, lun, partitionStartSector, partitionBytes, sectorSize]
        (uint64_t offset, uint32_t length, std::string* err) -> std::vector<uint8_t> {
        const uint64_t absOffset = partitionStartSector * (uint64_t)sectorSize + offset;
        const uint64_t startSector = absOffset / sectorSize;
        const uint64_t endSector = (absOffset + length + sectorSize - 1) / sectorSize;
        const uint64_t sectorCount = endSector - startSector;
        QByteArray buf;
        std::string innerErr;
        if (!h->firehose->readToByteArray(&buf, startSector, sectorCount, lun, sectorSize, &innerErr)) {
            if (err) *err = innerErr;
            return {};
        }
        const uint64_t skip = absOffset - startSector * (uint64_t)sectorSize;
        const size_t available = buf.size() > skip ? static_cast<size_t>(buf.size() - skip) : 0;
        const size_t take = static_cast<size_t>(std::min<uint64_t>(length, available));
        std::vector<uint8_t> out;
        out.reserve(take);
        const char* base = buf.data() + skip;
        out.insert(out.end(), base, base + take);
        return out;
    };

    swt::edl::SystemVersionInfo info;
    std::string err;
    bool ok = false;
    if (useSuper) {
        auto status = [&log](const QString& s) { if (log) log(s.toStdString()); };
        ok = swt::edl::SystemVersionReader::readSuper(reader, partitionBytes, &info, &err, status);
    } else {
        ok = swt::edl::SystemVersionReader::readPhysical(reader, partitionBytes, &info, &err);
    }
    if (!ok || info.isEmpty()) {
        setLastError(err.empty() ? "未读取到版本信息（分区结构未被识别）" : err);
        return 0;
    }

    auto q = [](const QString& s) { return jsonEsc(s.toStdString()); };
    std::ostringstream oss;
    oss << "{"
        << "\"brand\":\""         << q(info.brand)         << "\","
        << "\"marketName\":\""    << q(info.marketName)    << "\","
        << "\"model\":\""         << q(info.model)         << "\","
        << "\"device\":\""        << q(info.device)        << "\","
        << "\"project\":\""       << q(info.project)       << "\","
        << "\"platform\":\""      << q(info.platform)      << "\","
        << "\"androidVersion\":\"" << q(info.androidVersion) << "\","
        << "\"systemVersion\":\"" << q(info.systemVersion) << "\","
        << "\"otaVersion\":\""    << q(info.otaVersion)    << "\","
        << "\"securityPatch\":\"" << q(info.securityPatch) << "\","
        << "\"region\":\""       << q(info.region)        << "\","
        << "\"buildDate\":\""     << q(info.buildDate)     << "\","
        << "\"fingerprint\":\""   << q(info.fingerprint)   << "\""
        << "}";
    const std::string json = oss.str();
    std::strncpy(outJson, json.c_str(), outJsonSize - 1);
    outJson[outJsonSize - 1] = '\0';
    setLastError({});
    return 1;
}

// ─── Sahara 身份信息（JSON 字符串）─────────────────────────────────────
// 返回上传时缓存的 DeviceInfo；所有值原样输出（已转义 JSON 特殊字符）
void kcv_edl_sahara_get_identity(intptr_t handlePtr, char* buf, size_t bufSize)
{
    if (!buf || bufSize == 0) return;
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h) { std::strncpy(buf, "{}", bufSize - 1); buf[bufSize - 1] = '\0'; return; }

    // 先并入 Firehose 检测到的存储信息（如果已 Configure）
    if (h->firehose) h->firehose->enrichDeviceInfo(&h->saharaIdentity);
    const swt::edl::DeviceInfo& d = h->saharaIdentity;
    auto esc = [](const std::string& s) { return jsonEsc(s); };

    std::ostringstream oss;
    oss << "{"
        << "\"saharaVersion\":\""   << esc(d.saharaVersion)   << "\","
        << "\"serial\":\""          << esc(d.serial)          << "\","
        << "\"hwid\":\""            << esc(d.hwid)            << "\","
        << "\"msmId\":\""           << esc(d.msmId)           << "\","
        << "\"brand\":\""           << esc(d.brand)           << "\","
        << "\"model\":\""           << esc(d.model)           << "\","
        << "\"pkHash\":\""          << esc(d.pkHash)          << "\","
        << "\"sblVersion\":\""      << esc(d.sblVersion)      << "\","
        << "\"storageProduct\":\""  << esc(d.storageProduct)  << "\","
        << "\"productName\":\""     << esc(d.productName)     << "\","
        << "\"androidVersion\":\""  << esc(d.androidVersion)  << "\","
        << "\"securityPatch\":\""   << esc(d.securityPatch)   << "\","
        << "\"systemVersion\":\""   << esc(d.systemVersion)   << "\","
        << "\"storage\":\""         << esc(d.storage)         << "\","
        << "\"storageBytes\":"       << d.storageBytes
        << "}";
    const std::string json = oss.str();
    std::strncpy(buf, json.c_str(), bufSize - 1);
    buf[bufSize - 1] = '\0';
}

// ─── Firehose 配置 / 存储 / GPT ─────────────────────────────────────────

int32_t kcv_edl_firehose_configure(intptr_t handlePtr, const char* storage,
                                   KcvLogCallback logCb, void* logUser)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h) { setLastError("bad handle"); return 0; }
    swt::edl::StorageType stype = swt::edl::StorageType::Ufs;
    if (storage && std::string_view(storage) == "emmc") stype = swt::edl::StorageType::Emmc;

    swt::edl::LogCallback log = makeLog(logCb, logUser);
    h->cancelFlag.store(false);
    h->firehose = std::make_unique<swt::edl::FirehoseClient>(h->transport, h->cancelFlag, log, swt::edl::ProgressCallback{});
    std::string err;
    if (!h->firehose->configure(stype, &err)) {
        setLastError(err);
        h->firehose.reset();
        return 0;
    }
    setLastError({});
    return 1;
}

int32_t kcv_edl_firehose_get_storage_info(intptr_t handlePtr, uint32_t lun,
                                           uint64_t* outBytes, KcvLogCallback logCb, void* logUser)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h || !h->firehose) { setLastError("firehose not initialized"); return 0; }
    if (!outBytes) { setLastError("out bytes pointer null"); return 0; }

    (void)logCb; (void)logUser;
    std::string err;
    if (!h->firehose->getStorageInfo(lun, &err)) {
        setLastError(err);
        return 0;
    }
    // 将 Firehose 检测到的存储信息并入句柄缓存的身份信息
    h->firehose->enrichDeviceInfo(&h->saharaIdentity);
    *outBytes = h->saharaIdentity.storageBytes;
    setLastError({});
    return 1;
}

int32_t kcv_edl_firehose_read_gpt(intptr_t handlePtr, uint32_t lun, uint8_t* out,
                                  size_t outSize, KcvLogCallback logCb, void* logUser)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h || !h->firehose) { setLastError("firehose not initialized"); return 0; }
    if (!out || outSize < (uint32_t)(512 * 34)) { setLastError("gpt output buffer too small"); return 0; }

    (void)logCb; (void)logUser;
    std::string err;
    swt::edl::QByteArray buffer;
    // LBA 0 = protective MBR (512), LBA 1 = GPT header, LBA 2..33 = partition entries
    if (!h->firehose->readToByteArray(&buffer, 0, 34, lun, 512, &err)) {
        setLastError(err);
        return 0;
    }
    if (buffer.size() < 512 * 34) {
        setLastError("gpt: short read");
        return 0;
    }
    std::memcpy(out, buffer.data(), 512 * 34);
    setLastError({});
    return 1;
}

int32_t kcv_edl_firehose_read_partition(intptr_t handlePtr, uint64_t startSector,
                                         uint64_t sectors, uint32_t lun,
                                         uint16_t sectorSize,
                                         KcvLogCallback logCb, void* logUser,
                                         KcvProgressCallback progressCb, void* progressUser,
                                         uint8_t** outData, size_t* outSize)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h || !h->firehose) { setLastError("firehose not initialized"); return 0; }
    if (!outData || !outSize) { setLastError("output pointers null"); return 0; }

    swt::edl::LogCallback log = makeLog(logCb, logUser);
    swt::edl::ProgressCallback progress = makeProgress(progressCb, progressUser);
    h->firehose->setProgressCallback(progress);

    std::string err;
    swt::edl::QByteArray buf;
    if (!h->firehose->readToByteArray(&buf, startSector, sectors, lun, sectorSize, &err)) {
        setLastError(err);
        *outData = nullptr;
        *outSize = 0;
        return 0;
    }

    *outSize = buf.size();
    *outData = static_cast<uint8_t*>(std::malloc(*outSize));
    if (!*outData) {
        setLastError("oom while allocating partition buffer");
        *outSize = 0;
        return 0;
    }
    std::memcpy(*outData, buf.data(), *outSize);
    setLastError({});
    return 1;
}

int32_t kcv_edl_firehose_erase(intptr_t handlePtr, uint64_t startSector,
                               uint64_t sectors, uint32_t lun,
                               uint16_t sectorSize, KcvLogCallback logCb, void* logUser)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h || !h->firehose) { setLastError("firehose not initialized"); return 0; }
    (void)logCb; (void)logUser;
    std::string err;
    if (!h->firehose->erase(startSector, sectors, lun, static_cast<uint32_t>(sectorSize), &err)) {
        setLastError(err);
        return 0;
    }
    setLastError({});
    return 1;
}

int32_t kcv_edl_firehose_program(intptr_t handlePtr, uint64_t startSector,
                                 uint64_t sectors, uint32_t lun,
                                 uint16_t sectorSize, const uint8_t* data, size_t size,
                                 KcvLogCallback logCb, void* logUser,
                                 KcvProgressCallback progressCb, void* progressUser)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h || !h->firehose) { setLastError("firehose not initialized"); return 0; }
    if (!data || size == 0) { setLastError("program: empty data"); return 0; }

    swt::edl::LogCallback log = makeLog(logCb, logUser);
    swt::edl::ProgressCallback progress = makeProgress(progressCb, progressUser);
    h->firehose->setProgressCallback(progress);

    QMemReadDevice memDev;
    memDev.data = data;
    memDev.size = size;

    std::string err;
    if (!h->firehose->program(memDev, size, startSector, sectors, lun, static_cast<uint32_t>(sectorSize), &err)) {
        setLastError(err);
        return 0;
    }
    setLastError({});
    return 1;
}

int32_t kcv_edl_firehose_reboot(intptr_t handlePtr, int32_t toEdl, KcvLogCallback logCb, void* logUser)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h || !h->firehose) { setLastError("firehose not initialized"); return 0; }
    (void)logCb; (void)logUser;
    std::string err;
    if (!h->firehose->reboot(toEdl != 0, &err)) {
        setLastError(err);
        return 0;
    }
    setLastError({});
    return 1;
}

void kcv_edl_free(void* ptr) { std::free(ptr); }

// ─── GPT 解析 ───────────────────────────────────────────────────────────

int32_t kcv_edl_gpt_parse(const uint8_t* data, size_t size, uint32_t sectorSize,
                          uint32_t lun, void* partitionsOut, size_t maxPartitions,
                          size_t* count)
{
    if (!data || !partitionsOut || !count) { setLastError("bad args"); return 0; }
    std::vector<uint8_t> vec(data, data + size);
    std::vector<swt::edl::PartitionInfo> parts;
    std::string err;
    if (!swt::edl::GptParser::parse(vec, sectorSize, lun, &parts, &err)) {
        setLastError(err);
        *count = 0;
        return 0;
    }

    uint8_t* out = static_cast<uint8_t*>(partitionsOut);
    const size_t entrySize = 280;
    size_t n = parts.size() < maxPartitions ? parts.size() : maxPartitions;
    for (size_t i = 0; i < n; ++i) {
        const swt::edl::PartitionInfo& p = parts[i];
        std::memset(out, 0, entrySize);
        std::strncpy(reinterpret_cast<char*>(out), p.name.c_str(), 127);
        std::strncpy(reinterpret_cast<char*>(out) + 128, p.typeGuid.c_str(), 63);
        std::strncpy(reinterpret_cast<char*>(out) + 128 + 64, p.uniqueGuid.c_str(), 63);
        uint32_t lun32 = p.lun;
        std::memcpy(out + 128 + 64 + 64, &lun32, sizeof(lun32));
        const uint64_t first = p.firstLba, last = p.lastLba;
        std::memcpy(out + 128 + 64 + 64 + 4, &first, sizeof(first));
        std::memcpy(out + 128 + 64 + 64 + 12, &last, sizeof(last));
        out += entrySize;
    }
    *count = n;
    return 1;
}

// ─── rawprogram XML（分析 / 刷写）───────────────────────────────────────────
int32_t kcv_edl_flash_xml_analyze(const char* const* xmlPaths, size_t xmlCount,
                                  char* outJson, size_t outJsonSize)
{
    if (!xmlPaths || xmlCount == 0) { setLastError("no xml paths"); return 0; }
    if (!outJson || outJsonSize == 0) { setLastError("json output buffer required"); return 0; }
    outJson[0] = '\0';

    QStringList paths;
    for (size_t i = 0; i < xmlCount; ++i) {
        if (xmlPaths[i] && xmlPaths[i][0]) paths.push_back(QString(xmlPaths[i]));
    }
    if (paths.empty()) { setLastError("all xml paths empty"); return 0; }

    swt::edl::RawProgramPlan plan;
    std::string err;
    if (!swt::edl::RawProgramParser::parse(paths, &plan, &err)) {
        setLastError(err);
        return 0;
    }

    std::ostringstream oss;
    oss << "{\"entries\":[";
    bool first = true;
    for (const swt::edl::RawProgramEntry& entry : plan.entries) {
        if (!first) oss << ',';
        first = false;
        uint64_t sizeBytes = 0;
        if (!entry.dynamicSuper) {
            const QFileInfo info(entry.sourcePath);
            if (info.isFile()) sizeBytes = static_cast<uint64_t>(info.size());
        }
        oss << "{\"label\":\"" << jsonEsc(entry.label.toStdString()) << "\","
            << "\"filename\":\"" << jsonEsc(entry.filename.toStdString()) << "\","
            << "\"imagePath\":\"" << jsonEsc(entry.sourcePath.toStdString()) << "\","
            << "\"lun\":" << entry.lun << ","
            << "\"sectorCount\":" << entry.sectorCount << ","
            << "\"sizeBytes\":" << sizeBytes << ","
            << "\"startResolved\":" << (entry.startSectorResolved ? "true" : "false") << ","
            << "\"dynamicSuper\":" << (entry.dynamicSuper ? "true" : "false") << "}";
    }
    oss << "],\"warnings\":[";
    first = true;
    for (const QString& warning : plan.warnings) {
        if (!first) oss << ',';
        first = false;
        oss << "\"" << jsonEsc(warning.toStdString()) << "\"";
    }
    oss << "],\"totalBytes\":" << plan.totalSourceBytes
        << ",\"splitSuper\":" << (plan.hasSplitSuper() ? "true" : "false")
        << ",\"superEntryCount\":" << plan.superEntryCount
        << ",\"dynamicSuperCount\":" << plan.dynamicSuperCount
        << "}";

    const std::string json = oss.str();
    std::strncpy(outJson, json.c_str(), outJsonSize - 1);
    outJson[outJsonSize - 1] = '\0';
    setLastError({});
    return 1;
}

int32_t kcv_edl_flash_xml(intptr_t handlePtr, const char* const* xmlPaths, size_t xmlCount,
                          int32_t allowProtected, const char* storage,
                          KcvLogCallback logCb, void* logUser,
                          KcvProgressCallback progressCb, void* progressUser,
                          KcvCancelCallback cancelCb, void* cancelUser,
                          char* outSummary, size_t outSummarySize)
{
    auto* h = reinterpret_cast<KcvEdl*>(handlePtr);
    if (!h || !h->firehose) { setLastError("firehose not initialized"); return 0; }
    if (!xmlPaths || xmlCount == 0) { setLastError("no xml paths"); return 0; }

    QStringList paths;
    for (size_t i = 0; i < xmlCount; ++i) {
        if (xmlPaths[i] && xmlPaths[i][0]) paths.push_back(QString(xmlPaths[i]));
    }
    if (paths.empty()) { setLastError("all xml paths empty"); return 0; }

    const bool ufs = !(storage && std::string_view(storage) == "emmc");
    h->cancelFlag.store(false, std::memory_order_relaxed);

    swt::edl::FlashXmlOptions opts;
    opts.allowProtected = allowProtected != 0;
    opts.ufs = ufs;
    opts.sectorSize = ufs ? 4096 : 512;
    LogCallback log = makeLog(logCb, logUser);
    opts.log = [log](const QString& s) { if (log) log(s.toStdString()); };
    opts.progress = makeProgress(progressCb, progressUser);
    opts.cancelled = [h, cancelCb, cancelUser]() -> bool {
        if (cancelCb && cancelCb(cancelUser)) {
            h->cancelFlag.store(true, std::memory_order_relaxed);
            return true;
        }
        return h->cancelFlag.load(std::memory_order_relaxed);
    };

    swt::edl::FlashXmlSummary summary;
    std::string err;
    if (!swt::edl::flashXml(*h->firehose, paths, opts, &summary, &err)) {
        setLastError(err);
        return 0;
    }
    if (outSummary && outSummarySize > 0) {
        char tmp[256];
        std::snprintf(tmp, sizeof(tmp),
            "{\"entries\":%d,\"totalBytes\":%llu,\"patchesApplied\":%d,\"superEntries\":%d}",
            summary.entries, static_cast<unsigned long long>(summary.totalBytes),
            summary.patchesApplied, summary.superEntries);
        std::strncpy(outSummary, tmp, outSummarySize - 1);
        outSummary[outSummarySize - 1] = '\0';
    }
    setLastError({});
    return 1;
}
