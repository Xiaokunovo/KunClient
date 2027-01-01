// 小米线刷脚本（kc/tools/XiaomiFlashScript）的回归测试。
//
// 两条底线：
//   ① 可选脚本必须跟着线刷包实际内容走（全刷 / 保留数据 / 全刷回锁 / ……），
//      不能写死三档，也不能把不存在的脚本摆出来让用户选；
//   ② 刷写前的脚本清洗必须把「检测 / 校验 / 失败中止」全部清掉、只留刷写命令，
//      且 set_active（切换槽位）与 reboot（自动重启）必须保留 —— 少一条 reboot
//      刷完不重启，多一条 crclist 校验降级时就可能卡 Fastboot / 黑砖。

#include "kc/tools/XiaomiFlashScript.h"

#include <QDir>
#include <QFile>
#include <QTemporaryDir>

#include <iostream>

namespace {

int failures = 0;

void check(bool ok, const char* what)
{
    if (ok) {
        std::cout << "PASS " << what << '\n';
    } else {
        ++failures;
        std::cerr << "FAIL " << what << '\n';
    }
}

/// 一份典型的官方 MIUI 12.5+ flash_all.bat（含机型校验 / 防回滚 / crclist / 失败中止）。
QString officialFlashAllScript()
{
    return QStringLiteral(
        "@ECHO OFF\r\n"
        ":: 2022-02-23\r\n"
        ":: \r\n"
        "setlocal\r\n"
        "set PATH=%PATH%;%~dp0\r\n"
        "\r\n"
        "fastboot %* getvar product 2>&1 | findstr /r /c:\"^product: *umi\" || echo Missmatching image and device\r\n"
        "fastboot %* getvar product 2>&1 | findstr /r /c:\"^product: *umi\" || exit /B 1\r\n"
        "\r\n"
        "::check anti version\r\n"
        "if exist \"%~dp0images\\anti_version.txt\" (for /f \"delims==\" %a in (%~dp0images\\anti_version.txt) do (set CURRENT_ANTI_VER=%a))\r\n"
        "if [%CURRENT_ANTI_VER%] EQU [] set CURRENT_ANTI_VER=0\r\n"
        "for /f \"tokens=2 delims=: \" %%i in ('fastboot %* getvar anti 2^>^&1 ^| findstr /r /c:\"anti:\"') do (set version=%%i)\r\n"
        "if [%version%] EQU [] set version=0\r\n"
        "set anticheck=\"Current device antirollback version is greater than this pakcage\"\r\n"
        "if %version% GTR %CURRENT_ANTI_VER% echo %anticheck% | findstr /r /c:\"pass\" || @echo \"Antirollback check error\" && exit /B 1\r\n"
        "\r\n"
        "fastboot %* erase boot || @echo \"Erase boot error\" && exit /B 1\r\n"
        "fastboot %* flash crclist %~dp0images\\crclist.txt || @echo \"Flash crclist error\" && exit /B 1\r\n"
        "fastboot %* flash sparsecrclist %~dp0images\\sparsecrclist.txt || @echo \"Flash sparsecrclist error\" && exit /B 1\r\n"
        "fastboot %* flash xbl %~dp0images\\xbl.elf || @echo \"Flash xbl error\" && exit /B 1\r\n"
        "fastboot %* flash xbl_config %~dp0images\\xbl_config.elf || @echo \"Flash xbl_config error\" && exit /B 1\r\n"
        "fastboot %* flash tz %~dp0images\\tz.mbn || @echo \"Flash tz error\" && exit /B 1\r\n"
        "fastboot %* flash super %~dp0images\\super.img || @echo \"Flash super error\" && exit /B 1\r\n"
        "fastboot %* flash userdata %~dp0images\\userdata.img || @echo \"Flash userdata error\" && exit /B 1\r\n"
        "fastboot %* erase misc || @echo \"Erase misc error\" && exit /B 1\r\n"
        "fastboot %* set_active a || @echo \"Set active a error\" && exit /B 1\r\n"
        "fastboot %* reboot || @echo \"Reboot error\" && exit /B 1\r\n");
}

} // namespace

int main()
{
    using namespace kc::tools;

    // ── ① 官方 flash_all.bat：检测 / 校验全清，刷写命令 + set_active + reboot 全留 ──
    {
        const XiaomiSanitizeResult r = sanitizeXiaomiFlashScript(officialFlashAllScript());

        check(r.totalLines == 25, "official script has 25 logical lines");
        check(r.keptCommands == 9, "official script keeps 9 write commands");
        check(r.keptAux == 0, "official script keeps no aux command");
        check(r.droppedModelCheck == 2, "two product getvar checks are dropped");
        check(r.droppedAntiCheck == 6, "six anti-rollback check lines are dropped");
        check(r.droppedCrcCheck == 2, "crclist / sparsecrclist writes are dropped");
        check(r.droppedGuards == 9, "9 failure-abort guards are stripped");
        check(r.droppedNoise == 6, "six header / comment lines are dropped");
        check(r.removedChecks.size() == 8, "removed check samples are capped at 8");

        check(r.text.startsWith(QStringLiteral("@ECHO OFF\r\n")), "cleaned script starts with @ECHO OFF");
        check(r.text.contains(QStringLiteral("set PATH=%PATH%;%~dp0\r\n")), "PATH header keeps %~dp0");
        check(r.text.contains(QStringLiteral("fastboot %* erase boot\r\n")), "erase boot kept");
        check(r.text.contains(QStringLiteral("fastboot %* flash xbl %~dp0images\\xbl.elf\r\n")), "flash xbl kept");
        check(r.text.contains(QStringLiteral("fastboot %* flash super %~dp0images\\super.img\r\n")), "flash super kept");
        check(r.text.contains(QStringLiteral("fastboot %* erase misc\r\n")), "erase misc kept");
        check(r.text.contains(QStringLiteral("fastboot %* set_active a\r\n")), "set_active a kept (slot switch)");
        check(r.text.contains(QStringLiteral("fastboot %* reboot\r\n")), "reboot kept (auto reboot)");

        check(!r.text.contains(QStringLiteral("getvar"), Qt::CaseInsensitive), "getvar check is gone");
        check(!r.text.contains(QStringLiteral("findstr"), Qt::CaseInsensitive), "findstr check is gone");
        check(!r.text.contains(QStringLiteral("anti"), Qt::CaseInsensitive), "anti-rollback block is gone");
        check(!r.text.contains(QStringLiteral("sparsecrclist"), Qt::CaseInsensitive), "sparsecrclist write is gone");
        check(!r.text.contains(QStringLiteral("crclist"), Qt::CaseInsensitive), "crclist write is gone");
        check(!r.text.contains(QStringLiteral("||")), "failure-abort guards are gone");
        check(!r.text.contains(QStringLiteral("exit /B 1"), Qt::CaseInsensitive), "exit /B 1 is gone");
        check(!r.text.contains(QStringLiteral("@echo \"Flash"), Qt::CaseInsensitive), "error echo guards are gone");

        // 顺序保持：erase boot 在 flash xbl 之前，set_active 在 reboot 之前
        const int eraseIdx = r.text.indexOf(QStringLiteral("erase boot"));
        const int xblIdx = r.text.indexOf(QStringLiteral("flash xbl "));
        const int activeIdx = r.text.indexOf(QStringLiteral("set_active a"));
        const int rebootIdx = r.text.indexOf(QStringLiteral("fastboot %* reboot"));
        check(eraseIdx >= 0 && xblIdx > eraseIdx, "erase boot stays before flash xbl");
        check(activeIdx >= 0 && rebootIdx > activeIdx, "set_active stays before reboot");
    }

    // ── ② 回锁脚本：flashing lock 保留，检测照旧清掉 ─────────────────────────
    {
        const QString lockScript = QStringLiteral(
            "@ECHO OFF\r\n"
            "setlocal\r\n"
            "fastboot %* getvar product 2>&1 | findstr /r /c:\"^product: *houji\" || exit /B 1\r\n"
            "fastboot %* flash boot %~dp0images\\boot.img || @echo \"Flash boot error\" && exit /B 1\r\n"
            "fastboot %* flashing lock || @echo \"Flash lock error\" && exit /B 1\r\n"
            "fastboot %* reboot || @echo \"Reboot error\" && exit /B 1\r\n");
        const XiaomiSanitizeResult r = sanitizeXiaomiFlashScript(lockScript);
        check(r.keptCommands == 3, "lock script keeps flash + flashing lock + reboot");
        check(r.droppedModelCheck == 1, "lock script product check is dropped");
        check(r.text.contains(QStringLiteral("fastboot %* flashing lock\r\n")), "flashing lock is kept");
        check(r.text.contains(QStringLiteral("fastboot %* reboot\r\n")), "lock script reboot is kept");
        check(!r.text.contains(QStringLiteral("getvar"), Qt::CaseInsensitive), "lock script getvar is gone");
    }

    // ── ③ 老机型 oem lock：保留 oem lock，丢掉 oem device-info 检测 ──────────
    {
        const QString oemScript = QStringLiteral(
            "fastboot %* oem device-info || exit /B 1\r\n"
            "fastboot %* oem lock\r\n"
            "fastboot %* reboot\r\n");
        const XiaomiSanitizeResult r = sanitizeXiaomiFlashScript(oemScript);
        check(r.droppedModelCheck == 1, "oem device-info is treated as a check");
        check(r.keptCommands == 2, "oem lock + reboot are kept");
        check(r.text.contains(QStringLiteral("fastboot %* oem lock\r\n")), "oem lock is kept");
        check(!r.text.contains(QStringLiteral("device-info")), "oem device-info is gone");
    }

    // ── ④ ^ 续行合并后仍按整条命令处理 ─────────────────────────────────────
    {
        const QString contScript = QStringLiteral(
            "fastboot %* flash ^\r\n"
            "boot %~dp0images\\boot.img || @echo \"Flash boot error\" && exit /B 1\r\n"
            "fastboot %* reboot\r\n");
        const XiaomiSanitizeResult r = sanitizeXiaomiFlashScript(contScript);
        check(r.keptCommands == 2, "continued flash line is kept as one command");
        check(r.text.contains(QStringLiteral("fastboot %* flash boot %~dp0images\\boot.img\r\n")),
              "continued line is joined correctly");
        check(r.text.contains(QStringLiteral("fastboot %* reboot\r\n")), "reboot after continued line is kept");
    }

    // ── ⑤ 第三方包辅助命令：zstd 解压 / cd 保留，del 这类清理噪声丢掉 ────────
    {
        const QString thirdParty = QStringLiteral(
            "zstd -k -d %~dp0/super.img.zst -o %~dp0images/super.img\r\n"
            "cd %~dp0images/\r\n"
            "fastboot %* flash super %~dp0images/super.img || @echo \"Flash super error\" && exit 1\r\n"
            "del super.img\r\n");
        const XiaomiSanitizeResult r = sanitizeXiaomiFlashScript(thirdParty);
        check(r.keptAux == 2, "zstd + cd are kept as aux commands");
        check(r.keptCommands == 1, "flash super is kept");
        check(r.droppedNoise == 1, "del cleanup line is dropped as noise");
        check(r.text.contains(QStringLiteral("zstd -k -d %~dp0/super.img.zst -o %~dp0images/super.img\r\n")),
              "zstd decompress is kept");
        check(r.text.contains(QStringLiteral("cd %~dp0images/\r\n")), "cd is kept");
        check(!r.text.contains(QStringLiteral("del super.img")), "del is dropped");
        check(!r.text.contains(QStringLiteral("exit 1")), "exit 1 guard is stripped");
    }

    // ── ⑥ 只有检测代码的脚本：清洗后 0 条刷写命令，调用方必须能识别出来 ─────
    {
        const QString onlyChecks = QStringLiteral(
            "fastboot %* getvar product 2>&1 | findstr /r /c:\"^product: *umi\" || exit /B 1\r\n");
        const XiaomiSanitizeResult r = sanitizeXiaomiFlashScript(onlyChecks);
        check(r.keptCommands == 0, "check-only script has zero write commands");
        check(r.keptAux == 0, "check-only script has zero aux commands");
        check(r.droppedChecks() == 1, "check-only script counts one dropped check");
        check(r.text.startsWith(QStringLiteral("@ECHO OFF")), "empty cleaned script still has the header");
    }

    // ── ⑦ 空内容 / 纯注释：不崩、0 条命令 ───────────────────────────────────
    {
        const XiaomiSanitizeResult empty = sanitizeXiaomiFlashScript(QString());
        check(empty.keptCommands == 0 && empty.totalLines == 0, "empty script yields nothing");
        const XiaomiSanitizeResult comments = sanitizeXiaomiFlashScript(
            QStringLiteral(":: only comments\r\nrem another\r\n\r\n"));
        check(comments.keptCommands == 0 && comments.keptAux == 0, "comment-only script yields no commands");
    }

    // ── ⑧ 解码：UTF-8 BOM 去掉；普通 ASCII / ANSI 原样 ──────────────────────
    {
        const QString bom = decodeXiaomiFlashScript(QByteArray("\xEF\xBB\xBF@ECHO OFF\r\n"));
        check(bom == QStringLiteral("@ECHO OFF\r\n"), "UTF-8 BOM is stripped on decode");
        const QString plain = decodeXiaomiFlashScript(QByteArray("fastboot %* reboot\r\n"));
        check(plain == QStringLiteral("fastboot %* reboot\r\n"), "plain ASCII decodes unchanged");
    }

    // ── ⑨ 脚本发现：按目录里实际存在的 flash_all*.bat 动态列出，已知档位优先 ──
    {
        QTemporaryDir dir;
        check(dir.isValid(), "temp rom dir is created");

        auto touch = [&dir](const char* name) {
            QFile f(QDir(dir.path()).filePath(QString::fromLatin1(name)));
            if (!f.open(QIODevice::WriteOnly)) return;
            f.write("@ECHO OFF\r\n");
        };
        touch("flash_all.bat");
        touch("flash_all_except_storage.bat");
        touch("flash_all_except_data_storage.bat");
        touch("flash_all_lock.bat");
        touch("flash_all_lock_crclist.bat");
        touch("flash_all_custom.bat");
        // 干扰项：不是 flash_all 系列，不能被列为可选脚本。
        touch("unrelated.bat");
        // 子目录里的脚本不算（只认线刷包根目录）。
        QDir(dir.path()).mkdir(QStringLiteral("images"));
        {
            QFile sub(QDir(dir.path()).filePath(QStringLiteral("images/flash_all_hidden.bat")));
            if (sub.open(QIODevice::WriteOnly)) sub.write("@ECHO OFF\r\n");
        }

        const QVector<XiaomiFlashScriptInfo> list = discoverXiaomiFlashScripts(dir.path());
        check(list.size() == 6, "six flash_all scripts discovered (subdir / unrelated excluded)");
        if (list.size() == 6) {
            check(list.at(0).fileName == QStringLiteral("flash_all.bat") && list.at(0).title == QStringLiteral("全部清除"),
                  "flash_all is listed first as 全部清除");
            check(list.at(0).wipesData && list.at(0).wipesStorage && !list.at(0).locksBl,
                  "flash_all wipes data+storage and does not lock");
            check(list.at(1).fileName == QStringLiteral("flash_all_except_storage.bat") &&
                      list.at(1).title == QStringLiteral("保留用户数据"),
                  "flash_all_except_storage is 保留用户数据");
            check(list.at(2).fileName == QStringLiteral("flash_all_except_data_storage.bat") &&
                      list.at(2).title == QStringLiteral("保留所有数据") && !list.at(2).wipesData,
                  "flash_all_except_data_storage is 保留所有数据");
            check(list.at(3).fileName == QStringLiteral("flash_all_lock.bat") &&
                      list.at(3).title == QStringLiteral("全部清除并回锁") && list.at(3).locksBl,
                  "flash_all_lock is 全部清除并回锁 with locksBl");
            check(list.at(4).fileName == QStringLiteral("flash_all_lock_crclist.bat") &&
                      list.at(4).locksBl && list.at(4).title.contains(QStringLiteral("回锁")),
                  "flash_all_lock_crclist is a lock variant");
            check(list.at(5).fileName == QStringLiteral("flash_all_custom.bat") && !list.at(5).known &&
                      list.at(5).title == QStringLiteral("flash_all_custom.bat"),
                  "unknown flash_all_* script is listed by file name");
        }

        // 只放两个脚本的包：只列这两个，不存在的不摆出来。
        QTemporaryDir dir2;
        QFile f2(QDir(dir2.path()).filePath(QStringLiteral("flash_all_lock.bat")));
        if (f2.open(QIODevice::WriteOnly)) f2.write("@ECHO OFF\r\n");
        f2.close();
        const QVector<XiaomiFlashScriptInfo> list2 = discoverXiaomiFlashScripts(dir2.path());
        check(list2.size() == 1 && list2.at(0).fileName == QStringLiteral("flash_all_lock.bat"),
              "only scripts that actually exist are listed");

        check(discoverXiaomiFlashScripts(dir2.path() + QStringLiteral("/no_such_dir")).isEmpty(),
              "nonexistent dir yields empty list");
        check(discoverXiaomiFlashScripts(QString()).isEmpty(), "empty dir yields empty list");
    }

    // ── ⑩ 勾选项（回锁 / 保数据）→ 自动挑对应的实际脚本 ─────────────────────
    {
        QTemporaryDir dir;
        check(dir.isValid(), "picker temp rom dir is created");
        auto touch = [&dir](const char* name) {
            QFile f(QDir(dir.path()).filePath(QString::fromLatin1(name)));
            if (f.open(QIODevice::WriteOnly)) f.write("@ECHO OFF\r\n");
        };
        touch("flash_all.bat");
        touch("flash_all_except_storage.bat");
        touch("flash_all_except_data_storage.bat");
        touch("flash_all_lock.bat");
        touch("flash_all_lock_crclist.bat");
        touch("flash_all_custom.bat");
        const QVector<XiaomiFlashScriptInfo> all = discoverXiaomiFlashScripts(dir.path());
        check(hasXiaomiLockScript(all), "full package has lock script");
        check(hasXiaomiKeepDataScript(all), "full package has keep-data script");
        auto pickName = [&all](bool relock, bool keep) {
            const int i = pickXiaomiFlashScript(all, relock, keep);
            return i >= 0 ? all.at(i).fileName : QStringLiteral("<none>");
        };
        check(pickName(false, false) == QStringLiteral("flash_all.bat"),
              "no option checked picks flash_all.bat");
        check(pickName(true, false) == QStringLiteral("flash_all_lock.bat"),
              "relock checked picks flash_all_lock.bat");
        check(pickName(false, true) == QStringLiteral("flash_all_except_data_storage.bat"),
              "keep-data checked picks flash_all_except_data_storage.bat");
        check(pickName(true, true) == QStringLiteral("flash_all_lock.bat"),
              "relock takes precedence over keep-data");

        // 没有 flash_all_lock.bat：回锁退回 crclist 变体。
        QTemporaryDir dir2;
        for (const char* n : { "flash_all.bat", "flash_all_lock_crclist.bat" }) {
            QFile f(QDir(dir2.path()).filePath(QString::fromLatin1(n)));
            if (f.open(QIODevice::WriteOnly)) f.write("@ECHO OFF\r\n");
        }
        const QVector<XiaomiFlashScriptInfo> l2 = discoverXiaomiFlashScripts(dir2.path());
        const int lockIdx = pickXiaomiFlashScript(l2, true, false);
        check(lockIdx >= 0 && l2.at(lockIdx).fileName == QStringLiteral("flash_all_lock_crclist.bat"),
              "relock falls back to flash_all_lock_crclist.bat");
        check(!hasXiaomiKeepDataScript(l2), "package without keep-data script reports no keep-data option");
        check(pickXiaomiFlashScript(l2, false, true) == -1,
              "keep-data checked without a keep-data script yields -1");

        // 只有回锁脚本：不勾任何项不擅自回锁（-1），勾回锁才用。
        QTemporaryDir dir3;
        {
            QFile f(QDir(dir3.path()).filePath(QStringLiteral("flash_all_lock.bat")));
            if (f.open(QIODevice::WriteOnly)) f.write("@ECHO OFF\r\n");
        }
        const QVector<XiaomiFlashScriptInfo> l3 = discoverXiaomiFlashScripts(dir3.path());
        check(hasXiaomiLockScript(l3), "lock-only package reports lock option");
        check(pickXiaomiFlashScript(l3, false, false) == -1,
              "lock-only package never silently selects the lock script");
        check(pickXiaomiFlashScript(l3, true, false) == 0, "lock-only package selects lock script when checked");
        check(pickXiaomiFlashScript(QVector<XiaomiFlashScriptInfo>(), false, false) == -1,
              "empty script list yields -1");
    }

    if (failures == 0)
        std::cout << "XiaomiFlashScriptTest: all checks passed\n";
    else
        std::cerr << "XiaomiFlashScriptTest: " << failures << " check(s) failed\n";
    return failures == 0 ? 0 : 1;
}