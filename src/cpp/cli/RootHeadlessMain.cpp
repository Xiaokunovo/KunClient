// Y700 一键免解 Root —— 无界面入口
//
// 供 Rust 版 Slint UI 的「快捷操作」菜单调用：进程启动后以 NDJSON 向 stdout
// 输出日志/阶段/进度/结果，不创建任何窗口。真实逻辑复用 kc::root::RootWorker
// （从 Y700Remote cold v3.2.3 移植的完整引擎）。
//
// 用法：
//   kun-root-cli.exe --model y700_5 --manager ksu --slot a --yes
//   kun-root-cli.exe --model y700_4 --manager apatch --slot ab --port COM3 --yes
//   kun-root-cli.exe --model y700_4 --action restore --yes
//   kun-root-cli.exe --model y700_5 --action manager --manager suki --yes
#include "kc/root/RootTypes.h"
#include "kc/root/RootWorker.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QJsonDocument>
#include <QJsonObject>
#include <QStringList>
#include <QTextStream>

#include <cstdio>

namespace {

QFile g_out;

void emitLine(const QJsonObject& object)
{
    if (!g_out.isOpen()) return;
    const QByteArray bytes = QJsonDocument(object).toJson(QJsonDocument::Compact) + '\n';
    g_out.write(bytes);
    g_out.flush();
}

void emitText(const QString& type, const QString& message)
{
    QJsonObject o;
    o.insert(QStringLiteral("type"), type);
    o.insert(QStringLiteral("message"), message);
    emitLine(o);
}

void usage()
{
    const char* text =
        "KunClient Y700 one-click root (headless)\n"
        "  --model <y700_4|y700_5|y700_5g>   target model (required)\n"
        "  --manager <ksu|suki|apatch>        root manager (default ksu)\n"
        "  --slot <a|b|ab>                    slot target (default a)\n"
        "  --action <root|restore|manager>    root / restore stock / ADB install manager\n"
        "  --port COM3                        9008 port; omit to reboot via ADB\n"
        "  --resources <dir>                  y700root resource directory\n"
        "  --firmware-dir <dir>               stock firmware dir (restore only)\n"
        "  --stage <dir>                      stage directory override\n"
        "  --no-prefer-root                   do not try `su -c reboot edl` first\n"
        "  --yes                              confirm destructive write (required)\n"
        "  --help                             show this help\n";
    std::fputs(text, stdout);
}

QString valueAfter(const QStringList& args, int& i, const QString& flag, bool* ok)
{
    if (args.at(i) == flag) {
        if (i + 1 >= args.size()) { *ok = false; return {}; }
        return args.at(++i);
    }
    if (args.at(i).startsWith(flag + QLatin1Char('='))) {
        return args.at(i).mid(flag.size() + 1);
    }
    return {};
}

} // namespace

int main(int argc, char* argv[])
{
    QCoreApplication app(argc, argv);

    g_out.open(stdout, QIODevice::WriteOnly);

    kc::root::RootRequest request;
    QString modelArg;
    QString managerArg = QStringLiteral("ksu");
    QString slotArg = QStringLiteral("a");
    QString actionArg = QStringLiteral("root");
    bool confirmed = false;

    const QStringList args = app.arguments().mid(1);
    for (int i = 0; i < args.size(); ++i) {
        const QString& arg = args.at(i);
        bool ok = true;
        if (arg == QStringLiteral("--help") || arg == QStringLiteral("-h")) {
            usage();
            return 0;
        }
        if (arg == QStringLiteral("--yes") || arg == QStringLiteral("-y")) {
            confirmed = true;
            continue;
        }
        if (arg == QStringLiteral("--no-prefer-root")) {
            request.preferRoot = false;
            continue;
        }
        QString v;
        if (!(v = valueAfter(args, i, QStringLiteral("--model"), &ok)).isEmpty() || !ok) {
            modelArg = v;
        } else if (!(v = valueAfter(args, i, QStringLiteral("--manager"), &ok)).isEmpty() || !ok) {
            managerArg = v;
        } else if (!(v = valueAfter(args, i, QStringLiteral("--slot"), &ok)).isEmpty() || !ok) {
            slotArg = v;
        } else if (!(v = valueAfter(args, i, QStringLiteral("--action"), &ok)).isEmpty() || !ok) {
            actionArg = v;
        } else if (!(v = valueAfter(args, i, QStringLiteral("--port"), &ok)).isEmpty() || !ok) {
            request.portName = v;
        } else if (!(v = valueAfter(args, i, QStringLiteral("--resources"), &ok)).isEmpty() || !ok) {
            request.resourceRoot = v;
        } else if (!(v = valueAfter(args, i, QStringLiteral("--firmware-dir"), &ok)).isEmpty() || !ok) {
            request.firmwareDir = v;
        } else if (!(v = valueAfter(args, i, QStringLiteral("--stage"), &ok)).isEmpty() || !ok) {
            request.stageOverride = v;
        } else if (arg.startsWith(QLatin1String("--"))) {
            emitText(QStringLiteral("error"), QStringLiteral("未知参数：%1").arg(arg));
            usage();
            return 2;
        }
        if (!ok) {
            emitText(QStringLiteral("error"), QStringLiteral("参数 %1 缺少取值").arg(arg));
            return 2;
        }
    }

    if (modelArg.isEmpty()) {
        emitText(QStringLiteral("error"), QStringLiteral("必须指定 --model"));
        return 2;
    }
    if (!confirmed) {
        emitText(QStringLiteral("error"),
                 QStringLiteral("缺少 --yes：一键 Root 会写设备分区，必须显式确认"));
        return 2;
    }

    request.model = kc::root::modelFromKey(modelArg);
    if (request.model == kc::root::Y700Model::Unknown) {
        emitText(QStringLiteral("error"), QStringLiteral("未知机型：%1").arg(modelArg));
        return 2;
    }
    if (managerArg == QStringLiteral("ksu")) {
        request.manager = kc::root::RootManagerKind::KernelSU;
    } else if (managerArg == QStringLiteral("suki")) {
        request.manager = kc::root::RootManagerKind::SukiSU;
    } else if (managerArg == QStringLiteral("apatch")) {
        request.manager = kc::root::RootManagerKind::APatch;
    } else if (managerArg == QStringLiteral("none")) {
        request.manager = kc::root::RootManagerKind::None;
    } else {
        emitText(QStringLiteral("error"), QStringLiteral("未知管理器：%1").arg(managerArg));
        return 2;
    }
    request.slotTarget = kc::root::slotFromKey(slotArg);
    if (actionArg == QStringLiteral("restore")) {
        request.action = kc::root::RootAction::RestoreOriginal;
    } else if (actionArg == QStringLiteral("manager")) {
        request.action = kc::root::RootAction::InstallManager;
    } else if (actionArg == QStringLiteral("root")) {
        request.action = kc::root::RootAction::Root;
    } else {
        emitText(QStringLiteral("error"), QStringLiteral("未知动作：%1").arg(actionArg));
        return 2;
    }

    // 默认资源根目录 = exe 旁的 y700root/
    if (request.resourceRoot.trimmed().isEmpty()) {
        request.resourceRoot = QDir(QCoreApplication::applicationDirPath())
                                   .filePath(QStringLiteral("y700root"));
    }

    kc::root::RootWorker worker;
    kc::root::RootCallbacks callbacks;
    callbacks.log = [](const QString& message) { emitText(QStringLiteral("log"), message); };
    callbacks.status = [](const QString& text) { emitText(QStringLiteral("status"), text); };
    callbacks.progress = [](int value) {
        QJsonObject o;
        o.insert(QStringLiteral("type"), QStringLiteral("progress"));
        o.insert(QStringLiteral("value"), value);
        emitLine(o);
    };
    callbacks.confirm = [](const QString& message) {
        emitText(QStringLiteral("confirm"), message);
        return true; // --yes 已显式确认；无界面模式不再二次询问
    };
    callbacks.androidWait = [](const QString& message) {
        emitText(QStringLiteral("wait"), message);
    };
    worker.setCallbacks(callbacks);

    int exitCode = 1;
    QObject::connect(&worker, &kc::root::RootWorker::finished,
                     [&exitCode](bool success, const QString& message,
                                 const kc::root::RootResult& result) {
        QJsonObject payload;
        payload.insert(QStringLiteral("success"), success);
        payload.insert(QStringLiteral("message"), message);
        payload.insert(QStringLiteral("model"), kc::root::modelKey(result.model));
        payload.insert(QStringLiteral("manager"), result.managerLabel);
        payload.insert(QStringLiteral("system"), result.systemName);
        payload.insert(QStringLiteral("currentSlot"), result.currentSlot);
        payload.insert(QStringLiteral("writtenSlots"), result.writtenSlots);
        payload.insert(QStringLiteral("writesStarted"), result.writesStarted);
        payload.insert(QStringLiteral("imagesWritten"), result.imagesWritten);
        payload.insert(QStringLiteral("imagesVerified"), result.imagesVerified);
        payload.insert(QStringLiteral("systemRequested"), result.systemRequested);
        payload.insert(QStringLiteral("androidBootConfirmed"), result.androidBootConfirmed);
        payload.insert(QStringLiteral("managerInstalled"), result.managerInstalled);
        payload.insert(QStringLiteral("stageDir"), result.stageDir);
        payload.insert(QStringLiteral("error"), result.error);
        QJsonObject o;
        o.insert(QStringLiteral("type"), QStringLiteral("result"));
        o.insert(QStringLiteral("data"), payload);
        emitLine(o);
        exitCode = success ? 0 : 1;
    });

    worker.run(request);
    return exitCode;
}
