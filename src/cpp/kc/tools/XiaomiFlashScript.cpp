#include "kc/tools/XiaomiFlashScript.h"

#include <QDir>
#include <QHash>
#include <QSet>

namespace kc::tools {

namespace {

/// 去掉 token 两侧的引号。
QString unquote(QString s)
{
    s = s.trimmed();
    if (s.size() >= 2 &&
        ((s.front() == QLatin1Char('"') && s.back() == QLatin1Char('"')) ||
         (s.front() == QLatin1Char('\'') && s.back() == QLatin1Char('\'')))) {
        return s.mid(1, s.size() - 2);
    }
    return s;
}

/// token 是不是某个可执行文件（fastboot / fastboot.exe / %~dp0fastboot.exe / zstd ...）。
bool isExeToken(const QString& token, const QString& exeLower)
{
    QString s = unquote(token).toLower();
    s.replace(QLatin1Char('\\'), QLatin1Char('/'));
    const int slash = s.lastIndexOf(QLatin1Char('/'));
    if (slash >= 0) s = s.mid(slash + 1);
    // `%~dp0fastboot.exe` 这种「宏展开后才是目录」的写法：目录部分没有分隔符。
    if (s.endsWith(exeLower + QStringLiteral(".exe"))) return true;
    return s == exeLower;
}

/// 按空白切 token（引号内的空格不参与切分 —— 我们只看命令头，路径整体不需要拆开）。
QStringList splitTokens(const QString& line)
{
    QStringList out;
    QString cur;
    bool inQuote = false;
    for (const QChar c : line) {
        if (c == QLatin1Char('"')) {
            inQuote = !inQuote;
            cur.append(c);
            continue;
        }
        if (!inQuote && c.isSpace()) {
            if (!cur.isEmpty()) {
                out.append(cur);
                cur.clear();
            }
            continue;
        }
        cur.append(c);
    }
    if (!cur.isEmpty()) out.append(cur);
    return out;
}

/// 已知官方档位的中文名 / 说明 / 标志位。
XiaomiFlashScriptInfo makeKnownInfo(const QString& lowerName, const QString& actualFile)
{
    XiaomiFlashScriptInfo info;
    info.fileName = actualFile;
    info.known = true;

    if (lowerName == QStringLiteral("flash_all.bat")) {
        info.title = QStringLiteral("全部清除");
        info.description = QStringLiteral("全刷：清除全部用户数据与内置存储，写入全部镜像。");
        info.wipesData = true;
        info.wipesStorage = true;
    } else if (lowerName == QStringLiteral("flash_all_except_storage.bat")) {
        info.title = QStringLiteral("保留用户数据");
        info.description = QStringLiteral("保留内置存储（照片 / 文件等），清除应用数据后全量刷写。");
        info.wipesData = true;
    } else if (lowerName == QStringLiteral("flash_all_except_data_storage.bat")) {
        info.title = QStringLiteral("保留所有数据");
        info.description = QStringLiteral("保留用户数据与内置存储，仅刷写系统分区。");
    } else if (lowerName == QStringLiteral("flash_all_lock.bat")) {
        info.title = QStringLiteral("全部清除并回锁");
        info.description = QStringLiteral("清除全部数据并重新锁定 Bootloader。");
        info.wipesData = true;
        info.wipesStorage = true;
        info.locksBl = true;
    } else if (lowerName == QStringLiteral("flash_all_lock_crclist.bat")) {
        info.title = QStringLiteral("全部清除并回锁（crclist）");
        info.description = QStringLiteral("清除全部数据并重新锁定 Bootloader；脚本里的 crclist 校验会被自动清除。");
        info.wipesData = true;
        info.wipesStorage = true;
        info.locksBl = true;
    } else {
        info.known = false;
    }
    return info;
}

bool isCommentLine(const QString& lower)
{
    return lower.startsWith(QStringLiteral("::")) ||
           lower == QStringLiteral("rem") ||
           lower.startsWith(QStringLiteral("rem ")) ||
           lower.startsWith(QStringLiteral("rem\t")) ||
           lower.startsWith(QStringLiteral("@rem ")) ||
           lower.startsWith(QStringLiteral("@rem\t"));
}

/// 按文件名（大小写不敏感）找下标，找不到返回 -1。
int findScriptIndex(const QVector<XiaomiFlashScriptInfo>& list, const QString& fileName)
{
    for (int i = 0; i < list.size(); ++i) {
        if (list.at(i).fileName.compare(fileName, Qt::CaseInsensitive) == 0) return i;
    }
    return -1;
}

/// 保留所有数据（不清用户数据、也不回锁）。
bool keepsAllData(const XiaomiFlashScriptInfo& info)
{
    return !info.locksBl && !info.wipesData;
}

} // namespace

QVector<XiaomiFlashScriptInfo> discoverXiaomiFlashScripts(const QString& romDir)
{
    QVector<XiaomiFlashScriptInfo> result;
    if (romDir.trimmed().isEmpty()) return result;

    QDir dir(romDir);
    if (!dir.exists()) return result;

    const QStringList files = dir.entryList(QStringList{ QStringLiteral("flash_all*.bat") },
                                            QDir::Files, QDir::Name | QDir::IgnoreCase);
    if (files.isEmpty()) return result;

    QHash<QString, QString> byLower;
    for (const QString& f : files) byLower.insert(f.toLower(), f);

    // 已知档位固定顺序：全刷 → 保留用户数据 → 保留所有数据 → 全刷回锁 → 全刷回锁(crclist)。
    static const QStringList kKnownOrder = {
        QStringLiteral("flash_all.bat"),
        QStringLiteral("flash_all_except_storage.bat"),
        QStringLiteral("flash_all_except_data_storage.bat"),
        QStringLiteral("flash_all_lock.bat"),
        QStringLiteral("flash_all_lock_crclist.bat"),
    };
    QSet<QString> consumed;
    for (const QString& known : kKnownOrder) {
        const auto it = byLower.constFind(known);
        if (it == byLower.constEnd()) continue;
        result.append(makeKnownInfo(known, it.value()));
        consumed.insert(known);
    }

    QStringList rest;
    for (const QString& f : files) {
        if (!consumed.contains(f.toLower())) rest.append(f);
    }
    rest.sort(Qt::CaseInsensitive);
    for (const QString& f : rest) {
        XiaomiFlashScriptInfo info;
        info.fileName = f;
        info.title = f;
        info.description = QStringLiteral("线刷包内的其它刷写脚本（%1），清洗后仅保留刷写命令执行。").arg(f);
        result.append(info);
    }
    return result;
}

bool hasXiaomiLockScript(const QVector<XiaomiFlashScriptInfo>& scripts)
{
    for (const auto& s : scripts) {
        if (s.locksBl) return true;
    }
    return false;
}

bool hasXiaomiKeepDataScript(const QVector<XiaomiFlashScriptInfo>& scripts)
{
    for (const auto& s : scripts) {
        if (keepsAllData(s)) return true;
    }
    return false;
}

int pickXiaomiFlashScript(const QVector<XiaomiFlashScriptInfo>& scripts, bool relock, bool keepData)
{
    if (scripts.isEmpty()) return -1;

    if (relock) {
        int i = findScriptIndex(scripts, QStringLiteral("flash_all_lock.bat"));
        if (i >= 0) return i;
        i = findScriptIndex(scripts, QStringLiteral("flash_all_lock_crclist.bat"));
        if (i >= 0) return i;
        for (int k = 0; k < scripts.size(); ++k) {
            if (scripts.at(k).locksBl) return k;
        }
        return -1;
    }

    if (keepData) {
        int i = findScriptIndex(scripts, QStringLiteral("flash_all_except_data_storage.bat"));
        if (i >= 0) return i;
        for (int k = 0; k < scripts.size(); ++k) {
            if (keepsAllData(scripts.at(k))) return k;
        }
        return -1;
    }

    int i = findScriptIndex(scripts, QStringLiteral("flash_all.bat"));
    if (i >= 0) return i;
    for (int k = 0; k < scripts.size(); ++k) {
        if (!scripts.at(k).locksBl) return k;
    }
    return -1;
}

QString decodeXiaomiFlashScript(const QByteArray& raw)
{
    if (raw.startsWith("\xEF\xBB\xBF"))
        return QString::fromUtf8(raw.constData() + 3, raw.size() - 3);
    return QString::fromLocal8Bit(raw);
}

XiaomiSanitizeResult sanitizeXiaomiFlashScript(const QString& content)
{
    XiaomiSanitizeResult r;

    // ── ① 归一化换行 + 合并行尾 ^ 续行 ────────────────────────────────────
    QString normalized = content;
    normalized.replace(QStringLiteral("\r\n"), QStringLiteral("\n"));
    normalized.replace(QLatin1Char('\r'), QLatin1Char('\n'));
    if (normalized.startsWith(QChar(0xFEFF))) normalized.remove(0, 1);

    QStringList lines;
    QString pending;
    const QStringList rawLines = normalized.split(QLatin1Char('\n'));
    for (const QString& rawLine : rawLines) {
        QString line = rawLine;
        if (line.endsWith(QLatin1Char('^'))) {
            pending += line.left(line.size() - 1).trimmed();
            pending += QLatin1Char(' ');
            continue;
        }
        if (!pending.isEmpty()) {
            line = pending + line.trimmed();
            pending.clear();
        }
        lines.append(line);
    }
    if (!pending.isEmpty()) lines.append(pending);

    const auto addCheckSample = [&r](const QString& line) {
        if (r.removedChecks.size() < 8) r.removedChecks.append(line);
    };

    QStringList kept;

    for (const QString& rawLine : lines) {
        const QString t = rawLine.trimmed();
        if (t.isEmpty()) continue;
        ++r.totalLines;

        const QString lower = t.toLower();

        // 注释（:: / rem / @rem）—— 直接丢。
        if (isCommentLine(lower)) {
            ++r.droppedNoise;
            continue;
        }

        // ── ② 防回滚检测整段 ─────────────────────────────────────────────
        // anti_version.txt / getvar anti / anticheck / CURRENT_ANTI_VER / %version%
        if (lower.contains(QStringLiteral("anti_version")) ||
            lower.contains(QStringLiteral("antirollback")) ||
            lower.contains(QStringLiteral("anticheck")) ||
            lower.contains(QStringLiteral("current_anti_ver")) ||
            lower.contains(QStringLiteral("getvar anti")) ||
            lower.contains(QStringLiteral("%version%"))) {
            ++r.droppedAntiCheck;
            addCheckSample(t);
            continue;
        }

        // ── ③ 机型 / 设备状态检测 ────────────────────────────────────────
        if (lower.contains(QStringLiteral("getvar")) ||
            lower.contains(QStringLiteral("findstr"))) {
            ++r.droppedModelCheck;
            addCheckSample(t);
            continue;
        }

        // 截掉 `|| @echo "..." && exit /B 1` 失败中止守卫：只留命令本身。
        QString left = t;
        bool hadGuard = false;
        const int guardPos = left.indexOf(QStringLiteral("||"));
        if (guardPos >= 0) {
            hadGuard = true;
            left = left.left(guardPos).trimmed();
        }
        if (left.startsWith(QLatin1Char('@'))) left = left.mid(1).trimmed();

        const QStringList toks = splitTokens(left);

        // ── ④ fastboot 命令：看子命令决定留还是丢 ────────────────────────
        int fbIdx = -1;
        for (int i = 0; i < toks.size(); ++i) {
            if (isExeToken(toks.at(i), QStringLiteral("fastboot"))) {
                fbIdx = i;
                break;
            }
        }
        if (fbIdx >= 0) {
            int k = fbIdx + 1;
            while (k < toks.size()) {
                const QString tk = unquote(toks.at(k));
                if (tk == QStringLiteral("%*")) {
                    ++k;
                    continue;
                }
                if (tk.startsWith(QLatin1Char('-'))) {
                    // 跳过 fastboot 选项；-s <serial> 还要带走后面的 serial。
                    k += (tk.compare(QStringLiteral("-s"), Qt::CaseInsensitive) == 0 && k + 1 < toks.size())
                             ? 2 : 1;
                    continue;
                }
                break;
            }
            const QString sub = (k < toks.size()) ? unquote(toks.at(k)).toLower() : QString();
            const QString arg = (k + 1 < toks.size()) ? unquote(toks.at(k + 1)).toLower() : QString();

            if (sub == QStringLiteral("flash")) {
                // crclist / sparsecrclist 是「校验写入」：降级时最容易在这里失败退出 → 卡 Fastboot。
                if (arg == QStringLiteral("crclist") || arg == QStringLiteral("sparsecrclist") ||
                    arg == QStringLiteral("crc")) {
                    ++r.droppedCrcCheck;
                    addCheckSample(t);
                    continue;
                }
                kept.append(left);
                ++r.keptCommands;
                if (hadGuard) ++r.droppedGuards;
                continue;
            }

            const bool writeCmd =
                sub == QStringLiteral("erase") || sub == QStringLiteral("format") ||
                sub == QStringLiteral("wipe") || sub == QStringLiteral("set_active") ||
                sub == QStringLiteral("setactive") || sub == QStringLiteral("reboot") ||
                sub.startsWith(QStringLiteral("reboot-")) ||
                (sub == QStringLiteral("flashing") && arg.startsWith(QStringLiteral("lock"))) ||
                (sub == QStringLiteral("oem") && arg.startsWith(QStringLiteral("lock")));
            if (writeCmd) {
                kept.append(left);
                ++r.keptCommands;
                if (hadGuard) ++r.droppedGuards;
                continue;
            }

            if (sub == QStringLiteral("oem")) { // oem device-info 之类的只读检测
                ++r.droppedModelCheck;
                addCheckSample(t);
                continue;
            }
            // 其它 fastboot 子命令（flashing unlock / devices ...）不是刷写代码。
            ++r.droppedNoise;
            continue;
        }

        // ── ⑤ 非 fastboot：只留前置辅助命令（zstd 解压 / cd 切目录）────────
        if (!toks.isEmpty()) {
            const QString first = unquote(toks.first());
            if (isExeToken(first, QStringLiteral("zstd")) ||
                first.compare(QStringLiteral("cd"), Qt::CaseInsensitive) == 0 ||
                first.compare(QStringLiteral("chdir"), Qt::CaseInsensitive) == 0 ||
                first.compare(QStringLiteral("pushd"), Qt::CaseInsensitive) == 0) {
                kept.append(left);
                ++r.keptAux;
                if (hadGuard) ++r.droppedGuards;
                continue;
            }
        }

        // ── ⑥ 其余全是噪声：echo / setlocal / set / if / exit / pause / 未知命令 ──
        ++r.droppedNoise;
    }

    // ── ⑦ 输出：固定 ASCII 头 + 按原顺序拼回保留命令 ───────────────────────
    QStringList out;
    out << QStringLiteral("@ECHO OFF");
    out << QStringLiteral(":: KunClient auto-sanitized flash script: checks stripped, flash commands only.");
    out << QStringLiteral("setlocal");
    out << QStringLiteral("set PATH=%PATH%;%~dp0");
    out << QString();
    out += kept;
    r.text = out.join(QStringLiteral("\r\n")) + QStringLiteral("\r\n");
    return r;
}

} // namespace kc::tools