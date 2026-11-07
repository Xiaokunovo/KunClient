#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::y700::ndm —— NDM（Neat Download Manager 1.4.10）本机接口协议
//
//  移植自 Y700Remote（cold v3.2.3）A\aP.cs / A\aQ.cs。协议要点：
//
//  ① WebSocket 握手：连 127.0.0.1:10007，发
//       GET /download HTTP/1.1
//       Host: 127.0.0.1:10007
//       Upgrade: websocket
//       Connection: Upgrade
//       Sec-WebSocket-Key: <base64(16 随机字节)>
//       Sec-WebSocket-Version: 13
//       Sec-WebSocket-Protocol: neatextension.v1
//     期望 `HTTP/1.1 101`，且响应含
//       Sec-WebSocket-Accept = base64(SHA1(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
//     和 `neatextension.v1`。
//
//  ② 握手后设备端会推 8 条文本消息；必须收到 `WinVersion1410` 才允许提交
//     （原工具：「只支持配套的 NDM 1.4.10」）。
//
//  ③ 提交任务：一条 **masked 文本帧**，payload 为 UTF-8：
//       1:GET\r\n
//       2:<URL>\r\n
//       6:normal\r\n
//       7:<文件字节数>\r\n
//       8:application/octet-stream\r\n
//
//  本文件只放**纯函数**（无 socket / 无注册表），可单测：
//    · buildSubmitPayload()     —— ③ 的 payload 构造与 URL 校验；
//    · buildWebSocketAccept()   —— ① 的 Accept 校验值；
//    · encodeClientTextFrame()  —— masked 文本帧编码（客户端必须带 mask）；
//    · decodeFrame()            —— 服务端帧解码（Engine 用；也用于单测回环）；
//    · percentFromStatusText()  —— "12.3 %" → 12（原工具进度解析口径）；
//    · unescapeUrlFilename()    —— 从 URL 取未转义文件名；
//    · isSafeFileName()         —— 拒绝路径穿越/非法文件名（NDM 返回的 filename 不可信）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>

namespace kc::y700::ndm {

/// NDM 扩展握手用的 WebSocket GUID（RFC 6455）。
inline constexpr const char* kWebSocketGuid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// 配套 NDM 版本标识（握手后收到的文本消息）。
inline constexpr const char* kSupportedVersionMessage = "WinVersion1410";

/// 校验下载链接：必须是 http/https 绝对地址、不含 CR/LF/NUL、长度不超 60000 字节。
bool validateDownloadUrl(const QString& url, QString* error);

/// 构造提交任务的 payload（③）。失败写 error。
QString buildSubmitPayload(const QString& url, qint64 length, QString* error);

/// 校验 WebSocket 握手响应头是否合法（101 + Accept + 子协议）。
bool validateHandshakeResponse(const QByteArray& responseHeaders, const QByteArray& clientKey,
                               QString* error);

/// 由客户端 key 计算 Sec-WebSocket-Accept 值。
QByteArray buildWebSocketAccept(const QByteArray& clientKey);

/// 生成一个随机 16 字节客户端 key 的 base64（握手用）。
QByteArray makeClientKey();

/// 编码客户端文本帧（FIN=1, opcode=1, MASK=1，payload 长度支持 7/16/64 位）。
QByteArray encodeClientTextFrame(const QByteArray& payload);

/// 解码服务端帧（无 mask）。buffer 必须包含完整帧。
/// consumed 返回本帧消耗字节数（含头部），payload 返回文本内容。
/// 分片帧 / 非文本 / 超长（> 1 MiB）返回 false 写 error（Engine 按错误停止）。
bool decodeFrame(const QByteArray& buffer, int* consumed, QByteArray* payload,
                 bool* isText, QString* error);

/// 从 NDM 状态文本（如 "12.3 %"）解析百分比；解析不到返回 -1。
int percentFromStatusText(const QString& text);

/// 从下载链接取最后一段并 URL 解码（原工具 Uri.UnescapeDataString(Segments.Last())）。
QString unescapeUrlFilename(const QString& url);

/// 文件名是否安全（非空、无路径分隔符、无非法字符、非 "."/".."、长度合理）。
bool isSafeFileName(const QString& name);

} // namespace kc::y700::ndm
