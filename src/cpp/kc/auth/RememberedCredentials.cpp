#include "kc/auth/RememberedCredentials.h"

#include "kc/config/AppStatePaths.h"

#include <QByteArray>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QSaveFile>

#ifdef Q_OS_WIN
#include <windows.h>
#include <wincrypt.h>
#endif

namespace kc::auth {
namespace {

constexpr const char* kFileMagic = "KC2.";

QString credPath() { return kc::AppStatePaths::Combine(QStringLiteral("credentials.dat")); }

#ifdef Q_OS_WIN
bool protect(const QByteArray& plain, QByteArray* out)
{
    DATA_BLOB in{};
    in.pbData = reinterpret_cast<BYTE*>(const_cast<char*>(plain.constData()));
    in.cbData = static_cast<DWORD>(plain.size());
    DATA_BLOB wrapped{};
    if (!CryptProtectData(&in, L"KunClient", nullptr, nullptr, nullptr,
                          CRYPTPROTECT_UI_FORBIDDEN, &wrapped))
        return false;
    *out = QByteArray(reinterpret_cast<char*>(wrapped.pbData), static_cast<int>(wrapped.cbData));
    LocalFree(wrapped.pbData);
    return true;
}
bool unprotect(const QByteArray& enc, QByteArray* out)
{
    DATA_BLOB in{};
    in.pbData = reinterpret_cast<BYTE*>(const_cast<char*>(enc.constData()));
    in.cbData = static_cast<DWORD>(enc.size());
    DATA_BLOB clear{};
    if (!CryptUnprotectData(&in, nullptr, nullptr, nullptr, nullptr,
                            CRYPTPROTECT_UI_FORBIDDEN, &clear))
        return false;
    *out = QByteArray(reinterpret_cast<char*>(clear.pbData), static_cast<int>(clear.cbData));
    LocalFree(clear.pbData);
    return true;
}
#else
// 非 Windows 平台没有 DPAPI：本项目只发 Windows（见 CMakeLists / build 脚本），
// 留个空实现让非 Windows 编译/静态分析不炸开，而不是偷偷降级成明文。
bool protect(const QByteArray&, QByteArray*) { return false; }
bool unprotect(const QByteArray&, QByteArray*) { return false; }
#endif

} // namespace

bool loadRememberedCredentials(QString* username, QString* password)
{
    const QString path = credPath();
    QFile f(path);
    if (!f.open(QIODevice::ReadOnly)) return false;
    const QByteArray raw = f.readAll();
    f.close();

    QByteArray plain;
    if (raw.startsWith(kFileMagic)) {
        const QByteArray enc = QByteArray::fromBase64(raw.mid(4));
        if (!enc.isEmpty() && unprotect(enc, &plain)) {
            const QJsonDocument doc = QJsonDocument::fromJson(plain);
            if (doc.isObject()) {
                const QString u = doc.object().value(QStringLiteral("username")).toString();
                const QString p = doc.object().value(QStringLiteral("password")).toString();
                if (!u.isEmpty()) {
                    if (username) *username = u;
                    if (password) *password = p;
                    return true;
                }
            }
        }
    }

    // 坏文件删掉：留着不会变好，只会每次启动都读到它。
    QFile::remove(path);
    return false;
}

bool saveRememberedCredentials(const QString& username, const QString& password)
{
    if (username.trimmed().isEmpty()) return false;

    QJsonObject o;
    o.insert(QStringLiteral("username"), username);
    o.insert(QStringLiteral("password"), password);
    const QByteArray plain = QJsonDocument(o).toJson(QJsonDocument::Compact);

    QByteArray enc;
    if (!protect(plain, &enc)) return false;

    const QString path = credPath();
    QDir().mkpath(QFileInfo(path).absolutePath());
    QSaveFile out(path);
    if (!out.open(QIODevice::WriteOnly)) return false;
    out.write(kFileMagic, qstrlen(kFileMagic));
    out.write(enc.toBase64());
    return out.commit();
}

void clearRememberedCredentials()
{
    QFile::remove(credPath());
}

} // namespace kc::auth
