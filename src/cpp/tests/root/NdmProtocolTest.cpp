// ─────────────────────────────────────────────────────────────────────────────
//  kc::y700::DownloadCatalog / kc::y700::ndm 单测
//
//  覆盖（Y700Remote cold v3.2.3 A\aP.cs / aQ.cs:100-380 + aO.cs 的协议口径）：
//    · download_catalog.json 真实资源：16 条 / 4 分类 / 全量 isValid；
//    · DownloadTypes：JSON 解析、坏数据拒绝、lengthText、categories 去重保序、
//      defaultDownloadDir、isValid 的 http(s)/控制字符/length 校验；
//    · NdmProtocol：提交 payload 精确字节、WebSocket Accept（RFC 6455 示例）、
//      客户端随机 key、masked/unmasked 帧编解码（7/16/64 位长度）、分片/非文本/
//      超长/不完整帧拒绝、握手响应校验、百分比解析、URL 文件名解码、文件名安全。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/y700/DownloadTypes.h"
#include "kc/y700/NdmProtocol.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QDir>
#include <QString>
#include <QStringList>
#include <QUrl>
#include <QVector>

#include <iostream>

namespace {

int g_checks = 0;
int g_failures = 0;

void check(bool ok, const QString& what)
{
    ++g_checks;
    if (!ok) {
        ++g_failures;
        std::cerr << "FAIL: " << what.toStdString() << '\n';
    }
}

void section(const char* name)
{
    std::cout << "-- " << name << '\n';
}

QString resourceDir()
{
    return QString::fromUtf8(KC_Y700_RESOURCE_DIR);
}

const kc::y700::DownloadCatalogItem* findItem(const QVector<kc::y700::DownloadCatalogItem>& items,
                                              const QString& id)
{
    for (const kc::y700::DownloadCatalogItem& item : items) {
        if (item.id == id) return &item;
    }
    return nullptr;
}

// 手工构造一个「按服务端口径」的无 mask 文本帧（7/16/64 位长度都支持）。
QByteArray makeServerTextFrame(const QByteArray& payload, quint8 opcode = 0x1,
                               bool finalFrame = true)
{
    QByteArray frame;
    frame.append(static_cast<char>((finalFrame ? 0x80 : 0x00) | (opcode & 0x0F)));
    const int length = payload.size();
    if (length < 126) {
        frame.append(static_cast<char>(length));
    } else if (length <= 0xFFFF) {
        frame.append(static_cast<char>(126));
        frame.append(static_cast<char>((length >> 8) & 0xFF));
        frame.append(static_cast<char>(length & 0xFF));
    } else {
        frame.append(static_cast<char>(127));
        const quint64 length64 = static_cast<quint64>(length);
        for (int shift = 56; shift >= 0; shift -= 8) {
            frame.append(static_cast<char>((length64 >> shift) & 0xFFu));
        }
    }
    frame.append(payload);
    return frame;
}

} // namespace

int main(int argc, char** argv)
{
    QCoreApplication application(argc, argv);   // defaultDownloadDir() 依赖 applicationDirPath()
    Q_UNUSED(application);

    using kc::y700::DownloadCatalog;
    using kc::y700::DownloadCatalogItem;
    using namespace kc::y700::ndm;

    // ── 1. 真实下载目录 ─────────────────────────────────────────────────────
    section("download_catalog.json：真实资源解析");
    const QString catalogPath = resourceDir() + QStringLiteral("/download/download_catalog.json");
    QVector<DownloadCatalogItem> catalog;
    QString error = QStringLiteral("sentinel");
    check(DownloadCatalog::load(catalogPath, &catalog, &error),
          QStringLiteral("加载真实 download_catalog.json（%1）").arg(error));
    check(error.isEmpty(), QStringLiteral("加载成功时 error 为空（%1）").arg(error));
    check(catalog.size() == 16, QStringLiteral("目录条目 16 条（实际 %1）").arg(catalog.size()));

    const QStringList categories = DownloadCatalog::categories(catalog);
    check(categories.size() == 4, QStringLiteral("分类 4 个（实际 %1）").arg(categories.size()));
    check(categories
              == QStringList{ QStringLiteral("官方包（四代）"), QStringLiteral("官方包（五代）"),
                              QStringLiteral("官方包（无极）"), QStringLiteral("移植包（四代）") },
          QStringLiteral("分类顺序正确：%1").arg(categories.join(QStringLiteral(" / "))));

    int validItems = 0;
    QString firstInvalid;
    for (const DownloadCatalogItem& item : catalog) {
        QString itemError;
        if (item.isValid(&itemError)) {
            ++validItems;
        } else if (firstInvalid.isEmpty()) {
            firstInvalid = item.id + QStringLiteral("：") + itemError;
        }
    }
    check(validItems == 16, QStringLiteral("16 条全部 isValid（实际 %1，%2）").arg(validItems).arg(firstInvalid));

    const DownloadCatalogItem* official259 = findItem(catalog, QStringLiteral("official_1.5.10.259"));
    check(official259 != nullptr, QStringLiteral("找到 official_1.5.10.259"));
    if (official259 != nullptr) {
        check(official259->category == QStringLiteral("官方包（四代）"), QStringLiteral("259 分类"));
        check(official259->title == QStringLiteral("ZUXOS 1.5.10.259"), QStringLiteral("259 标题"));
        check(official259->filename == QStringLiteral("TB322_ZUXOS_1.5.10.259_Tool.7z"),
              QStringLiteral("259 文件名"));
        check(official259->length == 10219346474LL, QStringLiteral("259 字节数"));
        check(official259->url.startsWith(QStringLiteral("http://")), QStringLiteral("259 链接为 http"));
        check(official259->lengthText() == QStringLiteral("9.5 GiB"),
              QStringLiteral("259 lengthText（实际 %1）").arg(official259->lengthText()));
    }

    const DownloadCatalogItem* unknownLength = findItem(catalog, QStringLiteral("official_1.1.11.120"));
    check(unknownLength != nullptr, QStringLiteral("找到 length=0 的条目"));
    if (unknownLength != nullptr) {
        check(unknownLength->length == 0, QStringLiteral("length=0 条目长度"));
        check(unknownLength->isValid(), QStringLiteral("length=0 仍 isValid（未知大小合法）"));
        check(unknownLength->lengthText() == QStringLiteral("未知大小"),
              QStringLiteral("length=0 lengthText（实际 %1）").arg(unknownLength->lengthText()));
    }

    const DownloadCatalogItem* chineseName = findItem(catalog, QStringLiteral("wuji_official_2.0.10.223"));
    check(chineseName != nullptr
              && chineseName->filename == QStringLiteral("拯救者y700五代无极 2.0.10.223.7z"),
          QStringLiteral("中文+空格文件名原样保留"));

    // ── 2. lengthText 单位 ──────────────────────────────────────────────────
    section("DownloadTypes::lengthText 单位换算");
    {
        DownloadCatalogItem item;
        item.length = 1024;
        check(item.lengthText() == QStringLiteral("1.0 KiB"), item.lengthText());
        item.length = 512;
        check(item.lengthText() == QStringLiteral("0.5 KiB"), item.lengthText());
        item.length = 1500;
        check(item.lengthText() == QStringLiteral("1.5 KiB"), item.lengthText());
        item.length = 1048576;
        check(item.lengthText() == QStringLiteral("1.0 MiB"), item.lengthText());
        item.length = 1572864;
        check(item.lengthText() == QStringLiteral("1.5 MiB"), item.lengthText());
        item.length = 1073741824;
        check(item.lengthText() == QStringLiteral("1.0 GiB"), item.lengthText());
        item.length = 13701431600LL;
        check(item.lengthText() == QStringLiteral("12.8 GiB"), item.lengthText());
        item.length = 0;
        check(item.lengthText() == QStringLiteral("未知大小"), item.lengthText());
        item.length = -1;
        check(item.lengthText() == QStringLiteral("未知大小"), item.lengthText());
    }

    // ── 3. isValid 校验 ─────────────────────────────────────────────────────
    section("DownloadCatalogItem::isValid");
    {
        DownloadCatalogItem item;
        item.id = QStringLiteral("x");
        item.category = QStringLiteral("c");
        item.title = QStringLiteral("t");
        item.url = QStringLiteral("https://example.com/a.7z");
        item.filename = QStringLiteral("a.7z");
        item.length = 1;
        QString itemError = QStringLiteral("sentinel");
        check(item.isValid(&itemError), QStringLiteral("合法条目 isValid"));
        check(itemError.isEmpty(), QStringLiteral("合法条目 error 为空（%1）").arg(itemError));

        DownloadCatalogItem broken = item;
        broken.url = QStringLiteral("ftp://example.com/a.7z");
        check(!broken.isValid(), QStringLiteral("ftp 链接被拒绝"));
        broken.url = QStringLiteral("not-a-url");
        check(!broken.isValid(), QStringLiteral("非绝对链接被拒绝"));
        broken.url = QStringLiteral("http://example.com/a.7z\r\nInjected: 1");
        check(!broken.isValid(), QStringLiteral("链接含 CRLF 被拒绝"));
        broken.url = QStringLiteral("http://example.com/a") + QChar(0);
        check(!broken.isValid(), QStringLiteral("链接含 NUL 被拒绝"));
        broken = item;
        broken.length = -1;
        check(!broken.isValid(), QStringLiteral("length<0 被拒绝"));
        broken = item;
        broken.id.clear();
        check(!broken.isValid(), QStringLiteral("缺少 id 被拒绝"));
        broken = item;
        broken.filename.clear();
        check(!broken.isValid(), QStringLiteral("缺少 filename 被拒绝"));
    }

    // ── 4. JSON 解析坏数据 ──────────────────────────────────────────────────
    section("DownloadCatalog::parse 坏数据拒绝");
    {
        QVector<DownloadCatalogItem> parsed;
        QString parseError;

        check(!DownloadCatalog::parse(QByteArrayLiteral("{"), &parsed, &parseError),
              QStringLiteral("坏 JSON 被拒绝"));
        check(parseError.contains(QStringLiteral("JSON 无效")), parseError);
        check(!DownloadCatalog::parse(QByteArrayLiteral("{}"), &parsed, &parseError),
              QStringLiteral("根节点非数组被拒绝"));
        check(!DownloadCatalog::parse(QByteArrayLiteral("[]"), &parsed, &parseError),
              QStringLiteral("空数组被拒绝"));
        check(parseError.contains(QStringLiteral("为空")), parseError);
        check(!DownloadCatalog::parse(QByteArrayLiteral("[1]"), &parsed, &parseError),
              QStringLiteral("非对象条目被拒绝"));
        check(!DownloadCatalog::parse(
                  QByteArrayLiteral("[{\"id\":\"x\"}]"), &parsed, &parseError),
              QStringLiteral("缺字段条目被拒绝"));
        check(parseError.contains(QStringLiteral("category")), parseError);
        check(!DownloadCatalog::parse(
                  QByteArrayLiteral("[{\"id\":\"x\",\"category\":\"c\",\"title\":\"t\","
                                    "\"url\":\"http://x/a\",\"filename\":\"a\",\"length\":\"1\"}]"),
                  &parsed, &parseError),
              QStringLiteral("length 非数字被拒绝"));
        check(parseError.contains(QStringLiteral("length")), parseError);
        check(!DownloadCatalog::parse(
                  QByteArrayLiteral("[{\"id\":\"x\",\"category\":\"c\",\"title\":\"t\","
                                    "\"url\":\"http://x/a\",\"filename\":\"a\",\"length\":-1}]"),
                  &parsed, &parseError),
              QStringLiteral("length<0 被拒绝"));

        const QByteArray good =
            QByteArrayLiteral("[{\"id\":\"x\",\"category\":\"c\",\"title\":\"t\","
                              "\"url\":\"http://x/a\",\"filename\":\"a\",\"length\":7,"
                              "\"extra\":\"ignored\"}]");
        check(DownloadCatalog::parse(good, &parsed, &parseError),
              QStringLiteral("合法 JSON 解析成功（%1）").arg(parseError));
        check(parsed.size() == 1 && parsed.first().length == 7 && parsed.first().url == QStringLiteral("http://x/a"),
              QStringLiteral("合法 JSON 字段解析正确"));

        check(!DownloadCatalog::load(resourceDir() + QStringLiteral("/download/not-there.json"),
                                     &parsed, &parseError),
              QStringLiteral("不存在的下载目录被拒绝"));
        check(parseError.contains(QStringLiteral("无法读取")), parseError);
    }

    // ── 5. categories 去重保序 / defaultDownloadDir ─────────────────────────
    section("categories 去重保序 + defaultDownloadDir");
    {
        QVector<DownloadCatalogItem> items(5);
        items[0].category = QStringLiteral("A");
        items[1].category = QStringLiteral("B");
        items[2].category = QStringLiteral("A");
        items[3].category = QStringLiteral("C");
        items[4].category = QStringLiteral("B");
        check(DownloadCatalog::categories(items)
                  == QStringList{ QStringLiteral("A"), QStringLiteral("B"), QStringLiteral("C") },
              QStringLiteral("重复分类去重并保持首次出现顺序"));

        const QString expected = QDir::cleanPath(QCoreApplication::applicationDirPath()
                                                 + QStringLiteral("/Y700Downloads"));
        check(DownloadCatalog::defaultDownloadDir() == expected,
              QStringLiteral("defaultDownloadDir=%1").arg(DownloadCatalog::defaultDownloadDir()));
    }

    // ── 6. WebSocket Accept（RFC 6455 示例）──────────────────────────────────
    section("WebSocket Accept / 随机 key");
    check(buildWebSocketAccept(QByteArrayLiteral("dGhlIHNhbXBsZSBub25jZQ=="))
              == QByteArrayLiteral("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
          QStringLiteral("RFC 6455 示例 Accept 值"));
    {
        const QByteArray key = makeClientKey();
        check(key.size() == 24, QStringLiteral("客户端 key base64 长度 24（16 字节；实际 %1）").arg(key.size()));
        const QByteArray decoded = QByteArray::fromBase64(key);
        check(decoded.size() == 16, QStringLiteral("key 解码后 16 字节（实际 %1）").arg(decoded.size()));
        check(makeClientKey() != key, QStringLiteral("两次随机 key 不同"));
    }

    // ── 7. 提交 payload ─────────────────────────────────────────────────────
    section("buildSubmitPayload 精确字节");
    {
        QString payloadError;
        const QString url = QStringLiteral("https://example.com/fw/TB322_Test.7z");
        const QString payload = buildSubmitPayload(url, 1234567890LL, &payloadError);
        const QByteArray expected =
            QByteArrayLiteral("1:GET\r\n2:https://example.com/fw/TB322_Test.7z\r\n"
                              "6:normal\r\n7:1234567890\r\n8:application/octet-stream\r\n");
        check(payloadError.isEmpty(), QStringLiteral("payload 成功时 error 为空（%1）").arg(payloadError));
        check(payload.toUtf8() == expected, QStringLiteral("payload 字节与 aP.cs 完全一致"));

        const QString zeroLength = buildSubmitPayload(QStringLiteral("http://47.107.164.148:5244/a/b.7z"),
                                                      0, &payloadError);
        check(zeroLength.contains(QStringLiteral("\r\n7:0\r\n")),
              QStringLiteral("length=0 时 payload 含 7:0"));

        check(buildSubmitPayload(url, -1, &payloadError).isEmpty(),
              QStringLiteral("负 length 被拒绝"));
        check(!payloadError.isEmpty(), QStringLiteral("负 length 有错误文案"));
        check(buildSubmitPayload(QStringLiteral("ftp://x/a.7z"), 1, &payloadError).isEmpty(),
              QStringLiteral("ftp 链接 payload 被拒绝"));
        check(buildSubmitPayload(QStringLiteral("http://x/a.7z\r\nInjected"), 1, &payloadError).isEmpty(),
              QStringLiteral("CRLF 注入 payload 被拒绝"));

        QString longUrl = QStringLiteral("http://x/");
        longUrl += QString(60000, QLatin1Char('a'));
        check(buildSubmitPayload(longUrl, 1, &payloadError).isEmpty(),
              QStringLiteral("超长链接被拒绝"));
        check(payloadError.contains(QStringLiteral("链接过长")) || payloadError.contains(QStringLiteral("无效")),
              QStringLiteral("超长文案：%1").arg(payloadError));
    }

    // ── 8. URL 校验 ─────────────────────────────────────────────────────────
    section("validateDownloadUrl");
    {
        QString urlError;
        check(validateDownloadUrl(QStringLiteral("http://47.107.164.148:5244/d/a.7z"), &urlError),
              QStringLiteral("http URL 通过"));
        check(validateDownloadUrl(QStringLiteral("https://zsk-cdn.lenovows.com/a.7z"), &urlError),
              QStringLiteral("https URL 通过"));
        check(!validateDownloadUrl(QString(), &urlError), QStringLiteral("空链接被拒绝"));
        check(!validateDownloadUrl(QStringLiteral("ftp://x/a.7z"), &urlError),
              QStringLiteral("ftp 被拒绝"));
        check(!validateDownloadUrl(QStringLiteral("/relative/a.7z"), &urlError),
              QStringLiteral("相对路径被拒绝"));
        check(!validateDownloadUrl(QStringLiteral("http://x/a.7z\n"), &urlError),
              QStringLiteral("含 LF 被拒绝"));
        check(!validateDownloadUrl(QStringLiteral("http://x/a") + QChar(0), &urlError),
              QStringLiteral("含 NUL 被拒绝"));
        check(!validateDownloadUrl(QStringLiteral("http:///a.7z"), &urlError),
              QStringLiteral("空 host 被拒绝"));
    }

    // ── 9. 握手响应校验 ─────────────────────────────────────────────────────
    section("validateHandshakeResponse");
    {
        const QByteArray clientKey = QByteArrayLiteral("dGhlIHNhbXBsZSBub25jZQ==");
        const QByteArray accept = buildWebSocketAccept(clientKey);
        QByteArray good = QByteArrayLiteral("HTTP/1.1 101 Switching Protocols\r\n"
                                            "Upgrade: websocket\r\n"
                                            "Connection: Upgrade\r\n"
                                            "Sec-WebSocket-Accept: ")
                          + accept
                          + QByteArrayLiteral("\r\nSec-WebSocket-Protocol: neatextension.v1\r\n\r\n");
        QString handshakeError;
        check(validateHandshakeResponse(good, clientKey, &handshakeError),
              QStringLiteral("合法握手响应通过（%1）").arg(handshakeError));

        QByteArray bad = good;
        bad.replace(QByteArrayLiteral("HTTP/1.1 101"), QByteArrayLiteral("HTTP/1.1 400"));
        check(!validateHandshakeResponse(bad, clientKey, &handshakeError),
              QStringLiteral("非 101 被拒绝"));

        bad = good;
        bad.replace(accept, QByteArrayLiteral("AAAAAAAAAAAAAAAAAAAAAAAAAAA="));
        check(!validateHandshakeResponse(bad, clientKey, &handshakeError),
              QStringLiteral("Accept 不匹配被拒绝"));

        bad = good;
        bad.replace(QByteArrayLiteral("neatextension.v1"), QByteArrayLiteral("other.protocol"));
        check(!validateHandshakeResponse(bad, clientKey, &handshakeError),
              QStringLiteral("缺少子协议被拒绝"));

        check(!validateHandshakeResponse(QByteArray(), clientKey, &handshakeError),
              QStringLiteral("空响应被拒绝"));
        check(handshakeError.contains(QStringLiteral("握手")), handshakeError);
    }

    // ── 10. 帧编解码 ────────────────────────────────────────────────────────
    section("WebSocket 帧编解码（7/16/64 位长度）");
    {
        // 7 位长度：masked 客户端帧 → decodeFrame 解回
        const QByteArray smallPayload = QByteArrayLiteral("WinVersion1410");
        const QByteArray smallFrame = encodeClientTextFrame(smallPayload);
        check(static_cast<quint8>(smallFrame.at(0)) == 0x81,
              QStringLiteral("客户端帧 FIN|opcode=text 字节 0x81"));
        check((static_cast<quint8>(smallFrame.at(1)) & 0x80) != 0,
              QStringLiteral("客户端帧带 MASK 位"));
        check((static_cast<quint8>(smallFrame.at(1)) & 0x7F) == smallPayload.size(),
              QStringLiteral("7 位长度编码"));
        check(smallFrame.size() == 2 + 4 + smallPayload.size(),
              QStringLiteral("7 位帧总长（实际 %1）").arg(smallFrame.size()));

        int consumed = 0;
        QByteArray decoded;
        bool isText = false;
        QString frameError;
        check(decodeFrame(smallFrame, &consumed, &decoded, &isText, &frameError),
              QStringLiteral("masked 7 位帧解码成功（%1）").arg(frameError));
        check(isText && decoded == smallPayload, QStringLiteral("masked 帧往返 payload 一致"));
        check(consumed == smallFrame.size(), QStringLiteral("consumed == 帧长"));

        // 服务端无 mask 文本帧
        const QByteArray serverFrame = makeServerTextFrame(smallPayload);
        check(serverFrame.size() == 2 + smallPayload.size(), QStringLiteral("服务端帧无 mask"));
        check(decodeFrame(serverFrame, &consumed, &decoded, &isText, &frameError)
                  && decoded == smallPayload && consumed == serverFrame.size(),
              QStringLiteral("unmasked 7 位帧解码往返"));

        // 16 位长度：200 字节
        QByteArray mediumPayload(200, 'A');
        mediumPayload[0] = 'x';
        const QByteArray mediumFrame = encodeClientTextFrame(mediumPayload);
        check(static_cast<quint8>(mediumFrame.at(1)) == (0x80 | 126),
              QStringLiteral("16 位长度标记 126"));
        check(static_cast<quint8>(mediumFrame.at(2)) == 0 && static_cast<quint8>(mediumFrame.at(3)) == 200,
              QStringLiteral("16 位长度大端编码"));
        check(decodeFrame(mediumFrame, &consumed, &decoded, &isText, &frameError)
                  && decoded == mediumPayload && consumed == mediumFrame.size(),
              QStringLiteral("masked 16 位帧往返一致"));

        // 64 位长度：70000 字节
        QByteArray largePayload(70000, 'B');
        largePayload[69999] = 'z';
        const QByteArray largeFrame = encodeClientTextFrame(largePayload);
        check(static_cast<quint8>(largeFrame.at(1)) == (0x80 | 127),
              QStringLiteral("64 位长度标记 127"));
        check(decodeFrame(largeFrame, &consumed, &decoded, &isText, &frameError)
                  && decoded == largePayload && consumed == largeFrame.size(),
              QStringLiteral("masked 64 位帧往返一致"));

        // 分片帧 / 非文本 / 超长 / 不完整
        const QByteArray fragment = makeServerTextFrame(smallPayload, 0x1, false);
        check(!decodeFrame(fragment, &consumed, &decoded, &isText, &frameError),
              QStringLiteral("分片帧被拒绝"));
        check(frameError.contains(QStringLiteral("分片")), frameError);

        const QByteArray binary = makeServerTextFrame(smallPayload, 0x2);
        check(!decodeFrame(binary, &consumed, &decoded, &isText, &frameError),
              QStringLiteral("二进制帧被拒绝"));
        check(frameError.contains(QStringLiteral("非文本")), frameError);

        QByteArray oversizedHeader;
        oversizedHeader.append(static_cast<char>(0x81));
        oversizedHeader.append(static_cast<char>(127));
        const quint64 tooLarge = static_cast<quint64>(1024 * 1024) + 1;
        for (int shift = 56; shift >= 0; shift -= 8) {
            oversizedHeader.append(static_cast<char>((tooLarge >> shift) & 0xFFu));
        }
        check(!decodeFrame(oversizedHeader, &consumed, &decoded, &isText, &frameError),
              QStringLiteral("超过 1MiB 的帧被拒绝"));
        check(frameError.contains(QStringLiteral("超出限制")), frameError);

        const QByteArray incomplete = smallFrame.left(smallFrame.size() - 1);
        check(!decodeFrame(incomplete, &consumed, &decoded, &isText, &frameError),
              QStringLiteral("不完整帧被拒绝"));
        check(frameError.contains(QStringLiteral("不完整")), frameError);

        check(!decodeFrame(QByteArrayLiteral("x"), &consumed, &decoded, &isText, &frameError),
              QStringLiteral("不足 2 字节被拒绝"));
    }

    // ── 11. 百分比 / URL 文件名 / 文件名安全 ────────────────────────────────
    section("percentFromStatusText");
    check(percentFromStatusText(QStringLiteral("12.3 %")) == 12, QStringLiteral("12.3 % → 12"));
    check(percentFromStatusText(QStringLiteral("12,3 %")) == 12, QStringLiteral("12,3 % → 12（逗号小数）"));
    check(percentFromStatusText(QStringLiteral("12.3%")) == 12, QStringLiteral("12.3% → 12"));
    check(percentFromStatusText(QStringLiteral("0.9 %")) == 0, QStringLiteral("0.9 % → 0（截断）"));
    check(percentFromStatusText(QStringLiteral("7 %")) == 7, QStringLiteral("7 % → 7"));
    check(percentFromStatusText(QStringLiteral("剩余 45 % · 3.2 MiB/s")) == 45,
          QStringLiteral("混合状态文本取首个百分比"));
    check(percentFromStatusText(QStringLiteral("100 %")) == 99, QStringLiteral("100 % 截到 99"));
    check(percentFromStatusText(QStringLiteral("99.9 %")) == 99, QStringLiteral("99.9 % → 99"));
    check(percentFromStatusText(QStringLiteral("正在下载")) == -1, QStringLiteral("无百分比 → -1"));
    check(percentFromStatusText(QString()) == -1, QStringLiteral("空文本 → -1"));

    section("unescapeUrlFilename");
    check(unescapeUrlFilename(QStringLiteral(
              "http://zsk-cdn.lenovows.com/%E7%9F%A5%E8%AF%86%E5%BA%93/TB322_ZUXOS_1.5.10.259_Tool.7z"))
              == QStringLiteral("TB322_ZUXOS_1.5.10.259_Tool.7z"),
          QStringLiteral("普通 URL 取最后一段"));
    {
        const QString chineseName = QStringLiteral("拯救者y700五代无极 2.0.10.223.7z");
        const QString encoded = QString::fromLatin1(QUrl::toPercentEncoding(chineseName));
        const QString url = QStringLiteral("http://47.107.164.148:5244/d/folder/") + encoded;
        check(unescapeUrlFilename(url) == chineseName,
              QStringLiteral("URL 解码中文文件名（实际 %1）").arg(unescapeUrlFilename(url)));
        check(unescapeUrlFilename(QStringLiteral("https://x/a/file.7z?token=1"))
                  == QStringLiteral("file.7z"),
              QStringLiteral("忽略查询参数"));
        check(unescapeUrlFilename(QStringLiteral("https://x/a/")).isEmpty(),
              QStringLiteral("末尾斜杠 → 空文件名"));
        check(unescapeUrlFilename(QStringLiteral("not a url")).isEmpty(),
              QStringLiteral("非法 URL → 空文件名"));
        check(unescapeUrlFilename(QString()).isEmpty(), QStringLiteral("空 URL → 空文件名"));
    }

    section("isSafeFileName");
    check(isSafeFileName(QStringLiteral("TB322_ZUXOS_1.5.10.259_Tool.7z")),
          QStringLiteral("普通固件文件名安全"));
    check(isSafeFileName(QStringLiteral("拯救者y700五代无极 2.0.10.223.7z")),
          QStringLiteral("中文+空格文件名安全"));
    check(isSafeFileName(QStringLiteral("file(1).zip")), QStringLiteral("括号文件名安全"));
    check(!isSafeFileName(QString()), QStringLiteral("空文件名拒绝"));
    check(!isSafeFileName(QStringLiteral(".")), QStringLiteral("「.」拒绝"));
    check(!isSafeFileName(QStringLiteral("..")), QStringLiteral("「..」拒绝"));
    check(!isSafeFileName(QStringLiteral("a/b.7z")), QStringLiteral("正斜杠拒绝"));
    check(!isSafeFileName(QStringLiteral("a\\b.7z")), QStringLiteral("反斜杠拒绝"));
    check(!isSafeFileName(QStringLiteral("C:a.7z")), QStringLiteral("盘符/ADS 拒绝"));
    check(!isSafeFileName(QStringLiteral("a:b.7z")), QStringLiteral("冒号拒绝"));
    check(!isSafeFileName(QStringLiteral("a?b.7z")), QStringLiteral("问号拒绝"));
    check(!isSafeFileName(QStringLiteral("a*b.7z")), QStringLiteral("星号拒绝"));
    check(!isSafeFileName(QStringLiteral("a|b.7z")), QStringLiteral("竖线拒绝"));
    check(!isSafeFileName(QStringLiteral("a<b.7z")), QStringLiteral("小于号拒绝"));
    check(!isSafeFileName(QStringLiteral("a>b.7z")), QStringLiteral("大于号拒绝"));
    check(!isSafeFileName(QStringLiteral("\"a\".7z")), QStringLiteral("引号拒绝"));
    check(!isSafeFileName(QStringLiteral("a.")), QStringLiteral("末尾点拒绝"));
    check(!isSafeFileName(QStringLiteral("a ")), QStringLiteral("末尾空格拒绝"));
    check(!isSafeFileName(QStringLiteral(" a")), QStringLiteral("开头空格拒绝"));
    check(!isSafeFileName(QStringLiteral("CON")), QStringLiteral("保留设备名 CON 拒绝"));
    check(!isSafeFileName(QStringLiteral("con.txt")), QStringLiteral("保留设备名 con.txt 拒绝"));
    check(!isSafeFileName(QStringLiteral("NUL.7z")), QStringLiteral("保留设备名 NUL.7z 拒绝"));
    check(!isSafeFileName(QStringLiteral("a\nb.7z")), QStringLiteral("换行拒绝"));
    check(!isSafeFileName(QStringLiteral("a") + QChar(0) + QStringLiteral(".7z")),
          QStringLiteral("NUL 字符拒绝"));
    check(!isSafeFileName(QString(300, QLatin1Char('a'))), QStringLiteral("超长文件名拒绝"));

    // ── 汇总 ────────────────────────────────────────────────────────────────
    std::cout << "== 共 " << g_checks << " 项断言，失败 " << g_failures << " 项\n";
    return g_failures == 0 ? 0 : 1;
}
