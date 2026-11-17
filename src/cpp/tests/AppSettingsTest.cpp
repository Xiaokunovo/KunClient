#include "kc/config/AppSettings.h"
#include "kc/config/AppStatePaths.h"

#include <QDir>
#include <QFile>
#include <QJsonDocument>
#include <QJsonObject>
#include <QString>
#include <QDateTime>

#include <iostream>

namespace {

int failures = 0;

void check(bool ok, const char* what)
{
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

} // namespace

// AppSettings 的文件持久化回归：配置走 %LOCALAPPDATA%\KunClientState\settings.json，
// 所以整个测试在一次性 temp LOCALAPPDATA 里跑，**绝不碰真实用户目录**。
// 覆盖的点：
//   ① 全新安装默认值 —— envCheckEnabled 必须是 false（PIPL 单独同意），fontFilePath 空；
//      并且设置迁移链 v1→v4 会顺带跑到 4；
//   ② save/load 往返 —— accentColor / fontFilePath / envCheckEnabled(用户显式开) 保持不变；
//   ③ 老 v3 配置（envCheckEnabled=true 的显式写入）→ v4 迁移强制关闭；
//   ④ fontFilePath 纯记录不做文件存在性校验（文件失效回落是 ThemeManager 的责任，
//      设置层不该 "帮" 用户删掉他的字体选择）。
int main()
{
    using namespace kc;

    const QString tmp = QDir::tempPath() + QStringLiteral("/kc-appsettings-test-")
        + QString::number(QDateTime::currentMSecsSinceEpoch());
    if (!QDir().mkpath(tmp)) {
        std::cerr << "cannot create temp LOCALAPPDATA: " << tmp.toStdString() << '\n';
        return 1;
    }
    qputenv("LOCALAPPDATA", tmp.toUtf8());

    // ── ① 全新安装默认值 ─────────────────────────────────────────────────
    {
        const AppSettings s = AppSettings::load();
        check(s.envCheckEnabled == false, "fresh install: envCheckEnabled defaults to false");
        check(s.fontFilePath.isEmpty(), "fresh install: fontFilePath is empty (system default)");
        check(s.accentColor.isEmpty(), "fresh install: accentColor is empty (theme default)");
        check(s.settingsVersion == 4, "fresh install: settingsVersion lands on 4 (v1->v4 chain)");
        check(s.uiTransparency == 1.0, "fresh install: uiTransparency migrated to 1.0");
    }

    // ── ② save → load 往返 ────────────────────────────────────────────────
    {
        AppSettings s = AppSettings::load();
        s.accentColor = QStringLiteral("#7c3aed");
        s.fontFilePath = QStringLiteral("C:/Windows/Fonts/msyh.ttc");
        s.envCheckEnabled = true;   // 用户在「诊断与日志」里显式打开
        s.save();

        const AppSettings back = AppSettings::load();
        check(back.accentColor == QStringLiteral("#7c3aed"), "roundtrip: accentColor persists");
        check(back.fontFilePath == QStringLiteral("C:/Windows/Fonts/msyh.ttc"),
              "roundtrip: fontFilePath persists");
        check(back.envCheckEnabled == true, "roundtrip: explicit user opt-in persists");
        check(back.settingsVersion == 4, "roundtrip: stays on v4");
    }

    // ── ③ 老 v3 配置 → v4 迁移 ────────────────────────────────────────────
    {
        // 手工写一个 settingsVersion=3 + envCheckEnabled=true 的老配置
        QJsonObject o;
        o["settingsVersion"] = 3;
        o["envCheckEnabled"] = true;
        o["accentColor"] = QStringLiteral("#111111");
        o["fontFilePath"] = QStringLiteral("C:/Windows/Fonts/simhei.ttf");
        const QString path = AppStatePaths::Combine(QStringLiteral("settings.json"));
        QFile f(path);
        if (!f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            std::cerr << "cannot write legacy fixture: " << path.toStdString() << '\n';
            return 1;
        }
        f.write(QJsonDocument(o).toJson());
        f.close();

        const AppSettings s = AppSettings::load();
        check(s.envCheckEnabled == false, "v3 legacy (envCheckEnabled=true) forced OFF (PIPL)");
        check(s.settingsVersion == 4, "v3 legacy settingsVersion migrated to 4");
        check(s.accentColor == QStringLiteral("#111111"), "v3 legacy: unrelated fields preserved (accent)");
        check(s.fontFilePath == QStringLiteral("C:/Windows/Fonts/simhei.ttf"),
              "v3 legacy: unrelated fields preserved (font)");

        // 迁移写入后再读一次：不能又被打开
        s.save();
        const AppSettings again = AppSettings::load();
        check(again.envCheckEnabled == false, "v3 legacy after save: still off");
        check(again.settingsVersion == 4, "v3 legacy after save: stays v4");
    }

    // ── ④ fontFilePath 不校验文件存在性（文件失效回落是 ThemeManager 的责任）──
    {
        AppSettings s = AppSettings::load();
        s.fontFilePath = QStringLiteral("C:/definitely/not/exist-font.ttf");
        s.save();
        const AppSettings back = AppSettings::load();
        check(back.fontFilePath == QStringLiteral("C:/definitely/not/exist-font.ttf"),
              "fontFilePath stored verbatim; no existence guessing at the settings layer");
    }

    // ── 清理 ─────────────────────────────────────────────────────────────
    QDir(tmp).removeRecursively();

    if (failures) {
        std::cerr << "AppSettingsTest: " << failures << " failure(s)\n";
        return 1;
    }
    std::cout << "PASS AppSettingsTest\n";
    return 0;
}
