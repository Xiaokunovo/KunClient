// ─────────────────────────────────────────────────────────────────────────────
//  KunClient — C++/Qt6 刷机工具入口
//
//  以 SWT-EDL 的 EDL 引擎为基底，扩展为完整的 KunClient 客户端。
//  GUI 模式（默认）+ 无头 CLI 模式（--cli，NDJSON stdin/stdout 协议）。
// ─────────────────────────────────────────────────────────────────────────────

#include "core/Types.h"
#include "kc/config/AppSettings.h"
#include "kc/config/ClientConfig.h"
#include "kc/config/ThemePack.h"
#include "kc/auth/AuthSession.h"
#include "kc/billing/SubscriptionService.h"
#include "ui/widgets/UpdateCheck.h"
#include "ui/widgets/ConfettiOverlay.h"
#include "kc/update/UpdateService.h"
#include "kc/diag/FlashHistory.h"
#include "kc/diag/SessionLog.h"
#include "kc/security/EnvReportService.h"
#include "kc/net/ApiClient.h"
#include "kc/tools/PlatformToolsManager.h"
#include "kc/tools/ResourcePack.h"
#include "kc/version.h"
#include "ui/MainShell.h"
#include "ui/dialogs/AnimatedDialog.h"
#include "ui/dialogs/LoginGate.h"
#include "ui/dialogs/DisclaimerDialog.h"
#include "ui/dialogs/CloudGuideDialog.h"
#include "ui/dialogs/FortuneDialog.h"
#include "ui/dialogs/EraseConfirmDialog.h"
#include "ui/dialogs/FlashHistoryDialog.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/widgets/LogView.h"
#include "ui/pages/EdlFlashPage.h"
#include "ui/pages/MtkFlashPage.h"
#include "ui/theme/ThemeManager.h"

#include <QApplication>
#include <QColor>
#include <QGuiApplication>
#include <QDateTime>
#include <QDialog>
#include <QDir>
#include <QEventLoop>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLabel>
#include <QLineEdit>
#include <QMenu>
#include <QMetaObject>
#include <QMetaType>
#include <QPointer>
#include <QPushButton>
#include <QScrollArea>
#include <QScrollBar>
#include <QSettings>
#include <QStackedWidget>
#include <QStyleFactory>
#include <QTableWidget>
#include <QThreadPool>
#include <QTimer>

#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace swt::edl {
int runHeadless(int argc, char** argv);
}

namespace {
qint64 g_bootMs = 0;

void bootMark(const char* what)
{
    if (qEnvironmentVariableIsEmpty("KC_TIMING")) return;
    const qint64 ms = QDateTime::currentMSecsSinceEpoch() - g_bootMs;
    std::fprintf(stderr, "[boot] %5lld ms  %s\n", static_cast<long long>(ms), what);
    std::fflush(stderr);
}

constexpr int kEnvRecheckIntervalMs = 10 * 60 * 1000;
constexpr int kEnvFirstCheckDelayMs = 3000;

class EnvCheckDriver : public QObject
{
public:
    explicit EnvCheckDriver(kc::security::EnvReportService* service, QObject* parent)
        : QObject(parent), m_service(service)
    {
        m_service->setParent(this);
        m_timer.setParent(this);
        m_timer.setInterval(kEnvRecheckIntervalMs);
        connect(&m_timer, &QTimer::timeout, this, [this] { check(QStringLiteral("复检")); });
    }

    void start()
    {
        if (m_started) return;
        m_started = true;
        QTimer::singleShot(kEnvFirstCheckDelayMs, this, [this] { check(QStringLiteral("启动")); });
        m_timer.start();
    }

    void check(const QString& why)
    {
        if (m_busy) {
            kc::diag::SessionLog::instance().append(QDateTime::currentDateTime(),
                                                    QStringLiteral("INFO"),
                                                    QStringLiteral("环境检测（%1）：跳过，上一轮采集还没结束").arg(why));
            return;
        }
        m_busy = true;
        QPointer<EnvCheckDriver> guard(this);
        QThreadPool::globalInstance()->start([guard, why] {
            QList<kc::security::EnvSignal> envSignals;
            try {
                envSignals = kc::security::EnvReportService::collectEnvironment();
            } catch (...) { envSignals.clear(); }
            QMetaObject::invokeMethod(qApp, [guard, why, envSignals] {
                if (!guard) return;
                guard->onCollected(why, envSignals);
            }, Qt::QueuedConnection);
        });
    }

    void checkBlocking(std::function<void(const kc::security::EnvReportResult&)> done)
    {
        QList<kc::security::EnvSignal> envSignals;
        try { envSignals = m_service->collect(); } catch (...) { envSignals.clear(); }
        m_service->reportSignals(envSignals, std::move(done));
    }

    int lastSignalCount() const { return m_lastSignalCount; }

private:
    void onCollected(const QString& why, const QList<kc::security::EnvSignal>& envSignals)
    {
        m_busy = false;
        m_lastSignalCount = int(envSignals.size());
        QPointer<EnvCheckDriver> guard(this);
        const int count = m_lastSignalCount;
        m_service->reportSignals(envSignals, [guard, why, count](const kc::security::EnvReportResult& r) {
            if (!guard) return;
            kc::diag::SessionLog::instance().append(QDateTime::currentDateTime(),
                                                    QStringLiteral("INFO"),
                                                    resultSummary(why, count, r));
        });
    }

    static QString resultSummary(const QString& why, int count,
                                 const kc::security::EnvReportResult& r)
    {
        if (r.reported) return QStringLiteral("环境检测（%1）：信号 %2 条，已上报").arg(why).arg(count);
        if (r.skipReason.contains(QStringLiteral("环境正常")))
            return QStringLiteral("环境检测（%1）：未发现风险信号，未上报").arg(why);
        const QString detail = r.reason.isEmpty() ? r.skipReason : r.reason;
        return QStringLiteral("环境检测（%1）：上报未完成（%2）").arg(why, detail);
    }

    kc::security::EnvReportService* m_service = nullptr;
    QTimer m_timer;
    bool m_busy = false;
    bool m_started = false;
    int m_lastSignalCount = 0;
};

} // namespace

int main(int argc, char** argv)
{
    // headless 模式优先（不创建 QApplication）
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--cli") == 0)
            return swt::edl::runHeadless(argc, argv);
    }

    g_bootMs = QDateTime::currentMSecsSinceEpoch();
    bootMark("process start");

    // 高 DPI：Windows 125% / 150% / 175% 缩放下保留小数缩放系数。
    // 若按整数取整，1280 的逻辑窗口在 125% 屏上会掉到 1024 实际像素，
    // 控件间距／字体跟着缩水，表现为「窗口尺寸不对、按钮挤在一起」。
    // 必须在 QApplication 构造前设置，构造后无效。
    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    QApplication app(argc, argv);
    app.setApplicationName(QStringLiteral("KunClient"));
    app.setApplicationDisplayName(QStringLiteral("KunClient"));
    app.setOrganizationName(QStringLiteral("KunAwa"));
    app.setApplicationVersion(QString::fromLatin1(kc::kVersionString));
    // 🔴 2026-11 重设计：换 Fusion 基础样式。
    //    Windows 原生样式下，QSpinBox / QComboBox 的右侧箭头、QSlider 的槽、
    //    QScrollBar 的箭头都走**系统绘制**，QSS 只能改颜色改不了形状 ——
    //    实测截图里设置页的 QSpinBox 露着一个黑色小三角，和整套浅色卡片格格不入。
    //    Fusion 是 Qt 自己的不依赖平台的实现，且完全接受 QPalette / QSS 驱动，
    //    换过之后箭头、勾选框、滚动条的形状与颜色都跟着主题令牌走。
    if (auto* fusion = QStyleFactory::create(QStringLiteral("Fusion"))) {
        QApplication::setStyle(fusion);
    }
    bootMark("QApplication ready");

    // 自定义类型跨线程排队投递的显式注册（HEAD 里的既有做法，精简 main.cpp 时
    // 被误删）：EdlFlashPage ↔ EdlWorker 之间的 queued 连接、以及
    // QMetaObject::invokeMethod 的字符串调用都依赖它们。
    qRegisterMetaType<swt::edl::StorageType>();
    qRegisterMetaType<swt::edl::SessionState>();
    qRegisterMetaType<swt::edl::PartitionInfo>();
    qRegisterMetaType<QVector<swt::edl::PartitionInfo>>();
    qRegisterMetaType<swt::edl::DeviceInfo>();
    qRegisterMetaType<swt::edl::OplusVipPackage>();

    kc::diag::SessionLog::instance();   // 构造即开始落盘

    // 主题
    // 🔴 QSettings 必须在**块作用域**里用完就销毁：它是 app 之后声明的局部的话，
    //    析构顺序会变成「QApplication 先死、QSettings 后死」，而 QSettings 析构时
    //    会写注册表 —— 此时 QApplication 已析构，Qt 内部状态被访问即为悬空
    //    （实测退出时 0xC0000005）。这里收进 {} 让它先于 app 析构。
    QString appearanceTheme;
    bool dark = false;
    {
        QSettings st(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
        appearanceTheme = st.value(QStringLiteral("appearance/theme")).toString();
        dark = st.value(QStringLiteral("appearance/darkTheme"), false).toBool();
    }
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--light") == 0) { appearanceTheme = QString::fromLatin1("light"); dark = false; }
        if (std::strcmp(argv[i], "--dark") == 0) { appearanceTheme = QString::fromLatin1("dark"); dark = true; }
        if (std::strcmp(argv[i], "--rainbow") == 0) appearanceTheme = QString::fromLatin1("rainbow");
    }
    // 隐藏主题：彩蛋解锁后 appearance/theme=rainbow。非彩虹时走 light/dark 二态。
    if (appearanceTheme == QStringLiteral("rainbow"))
        kc::ui::ThemeManager::instance().setTheme(kc::ui::ThemeId::Rainbow);
    else
        kc::ui::ThemeManager::instance().setDark(dark);
    const QColor accent(kc::AppSettings::current().accentColor);
    if (accent.isValid()) kc::ui::ThemeManager::instance().setAccent(accent);
    kc::ui::ThemeManager::instance().apply(app);

    // 探针：--screenshot [path]
    QString screenshotPath;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--screenshot") == 0 && i + 1 < argc)
            screenshotPath = QString::fromLocal8Bit(argv[++i]);
    }

    // 探针：--dump-ui（配合 --page）：把当前页可见的文本控件按行打到 stdout 后退出。
    // 用途：无 OCR 的 CI 里验收「订阅页在已登录/未登录态到底显示了什么」。
    bool dumpUi = false;
    // --dump-ui shell：dump 整个主窗（含顶栏/状态栏），用来验收「右下角订阅读数」这类
    // 不属于任何页面的常驻元素；不带 shell 时只 dump 当前页（页面级断言更快更稳）。
    bool dumpShell = false;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--dump-ui") != 0) continue;
        dumpUi = true;
        if (i + 1 < argc && std::strcmp(argv[i + 1], "shell") == 0) dumpShell = true;
    }

    // 探针：--xml <path>（EDL XML 预载）
    QStringList xmlProbePaths;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--xml") == 0 && i + 1 < argc)
            xmlProbePaths << QString::fromLocal8Bit(argv[++i]);
    }

    // 探针：--scatter <path>
    QString scatterProbe;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--scatter") == 0 && i + 1 < argc)
            scatterProbe = QString::fromLocal8Bit(argv[++i]);
    }

    // 探针：--page <key>（可重复）
    QStringList navPages;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--page") == 0 && i + 1 < argc)
            navPages << QString::fromLocal8Bit(argv[++i]);
    }

    // 探针：--tab <group>
    QString tabProbe;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--tab") == 0 && i + 1 < argc)
            tabProbe = QString::fromLocal8Bit(argv[++i]);
    }

    // 探针：--flash-history（仅展示）
    const bool flashHistoryProbe = [&] {
        for (int i = 1; i < argc; ++i) if (std::strcmp(argv[i], "--flash-history") == 0) return true;
        return false;
    }();

    // 探针：--theme-pack <name>
    QString themePackProbe;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--theme-pack") == 0 && i + 1 < argc)
            themePackProbe = QString::fromLocal8Bit(argv[++i]);
    }

    const bool skipLegal = qEnvironmentVariableIntValue("KC_SKIP_LEGAL") == 1;

    // 探针：--tools-check（CI / 发版冒烟用，不进 GUI）
    //  验证「随包 platform-tools → 工具缓存」这条本地部署链路：不联网、不开主窗，
    //  成功 exit 0，失败 exit 2，日志（来源目录 / 复制了哪些文件）打到 stderr。
    //  为什么要这个探针：安装包随包带 adb 之后，最容易出的问题是「装了但没复制成功」，
    //  而 GUI 里要点到某个 adb 功能才会触发它 —— CI 截图冒烟根本覆盖不到。
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--tools-check") != 0) continue;
        kc::PlatformToolsManager tools([](const QString& line) {
            std::fprintf(stderr, "[tools] %s\n", line.toUtf8().constData());
        });
        const bool ok = tools.ensureToolsExist();
        std::fprintf(stderr, "[tools] ready=%d adb=%s fastboot=%s\n", ok ? 1 : 0,
                     QFile::exists(tools.adbPath()) ? "yes" : "no",
                     QFile::exists(tools.fastbootPath()) ? "yes" : "no");
        std::fflush(stderr);
        return ok ? 0 : 2;
    }

    // 探针：--pack-check（资源包一键补齐冒烟）：缺什么补什么，
    // 验证「就绪检查 → 下载资源包」这条链路能从云端把 platform-tools / scrcpy 拉齐。
    // 成功 exit 0、失败 exit 2，明细打到 stderr。
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--pack-check") != 0) continue;
        const auto r = kc::tools::ensureResourcePack(nullptr, [](const QString& line) {
            std::fprintf(stderr, "[pack] %s\n", line.toUtf8().constData());
        });
        std::fprintf(stderr, "[pack] tools=%d(downloaded=%d) scrcpy=%d(downloaded=%d)%s%s\n",
                     r.toolsOk ? 1 : 0, r.toolsAttempted ? 1 : 0,
                     r.scrcpyOk ? 1 : 0, r.scrcpyAttempted ? 1 : 0,
                     r.error.isEmpty() ? "" : " error=",
                     r.error.isEmpty() ? "" : r.error.toUtf8().constData());
        std::fflush(stderr);
        return (r.toolsOk && r.scrcpyOk) ? 0 : 2;
    }

    // 探针：--sig-check（服务端签名契约冒烟；排查「登录提示请升级客户端」用）
    //  先握手，再向 /api/v2/login 发一个空 JSON：
    //    · 400 → 签名/协议被服务端接受，拦的是「请输入用户名和密码」业务校验（正常）；
    //    · 401 SIG_* → 客户端签名没被接受，登录窗会把它显示成「协议不匹配，请升级」；
    //    · http=0 → 网络不通 / TLS 失败。
    //  不碰任何账号（空 body 在业务校验前就返回），可以放心在 CI 里跑。
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--sig-check") != 0) continue;
        kc::net::ApiClient api;
        api.setBaseUrl(kc::ClientConfig::ServerUrl());
        int exitCode = 3;
        QEventLoop loop;
        api.handshake([&api, &exitCode, &loop](bool hsOk, const QString& hsErr) {
            if (!hsOk) {
                std::fprintf(stderr, "[sig] handshake failed: %s\n", hsErr.toUtf8().constData());
                exitCode = 4;
                loop.quit();
                return;
            }
            api.post(QStringLiteral("/api/v2/login"), QByteArrayLiteral("{}"),
                     [&exitCode, &loop](const kc::net::ApiResult& r) {
                         std::fprintf(stderr, "[sig] http=%d code=%s msg=%s\n", r.httpStatus,
                                      r.errorCode.toUtf8().constData(),
                                      r.error.toUtf8().constData());
                         exitCode = (r.httpStatus == 400) ? 0 : 2;
                         loop.quit();
                     });
        });
        loop.exec();
        std::fflush(stderr);
        return exitCode;
    }

    // 法律声明闸门（对标 C# App.OnStartup：disclaimer 挡在主窗口之前）。
    // 未同意当前版本的条款就不进主界面；同意后落盘 legalAcceptedVersion。
    // KC_SKIP_LEGAL=1 可整体跳过本闸门（CI / 截图探针用）。
    if (!skipLegal
        && kc::AppSettings::current().legalAcceptedVersion
               < kc::ui::DisclaimerDialog::LegalVersion) {
        kc::ui::DisclaimerDialog dlg(/*enforce=*/true);
        if (dlg.exec() != QDialog::Accepted) return 0;
        kc::AppSettings::current().legalAcceptedVersion = kc::ui::DisclaimerDialog::LegalVersion;
        kc::AppSettings::current().save();
    }

    // 登录态：**强制登录**（2026-11-14 用户要求恢复强制，覆盖 2.3.4 的可选口径）。
    //   · 未登录 → 阻断式登录窗挡在主界面之前，直到登陆成功或用户取消（取消 = 退出进程）；
    //   · 离线 / 服务器不可达 → 用本地缓存会话放行（restore 纯本地，不碰网络）；
    //     无缓存则停在登录窗重试（可退出），不假装成功、不静默进入；
    //   · 「下次自动登录」（登录框勾选，落 QSettings login/autoLogin，默认开）：记住登录
    //     且 token 未过期 → 直接进主界面；关掉它则每次都要显式登录；
    //   · 法务闸门在登录之前（沿用）；KC_SKIP_LOGIN=1 或 --screenshot 跳过（CI / 截图探针）。
    {
        kc::auth::AuthSession::instance().restore();
        const bool skipLogin =
            qEnvironmentVariable("KC_SKIP_LOGIN").compare(QLatin1String("1"), Qt::CaseInsensitive) == 0
            || !screenshotPath.isEmpty();
        const QSettings loginSettings(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
        const bool autoLogin =
            loginSettings.value(QStringLiteral("login/autoLogin"), true).toBool();
        const bool canAutoEnter = kc::auth::AuthSession::instance().isLoggedIn() && autoLogin;
        if (!skipLogin && !canAutoEnter) {
            if (!kc::ui::runBlockingLogin(nullptr)) return 0;
        }
    }

    // 订阅：QApplication 之后、MainShell 之前启动 —— 先读本地快照同步闸门
    // （离线也能用），再异步刷新；MainShell 的顶栏胶囊/拦截弹窗靠它的信号驱动。
    // KC_SKIP_LICENSE=1 只影响闸门判断（CI/排障），仍会正常拉取状态。
    kc::billing::SubscriptionService::instance().start();

    kc::ui::MainShell shell;
    shell.show();
    bootMark("main shell shown");

    // 更新结果确认（2026-11-18）：更新会退出并重启，成功与失败都发生在「另一个进程」。
    // 退出前写入 update/pendingTargetVersion，这里对一下版本号：
    //   · 目标 == 当前 → 更新成功（彩带 + 明确告知）
    //   · 目标 != 当前 → 更新没完成（安装失败 / 被安全软件拦截 / 中途关机）
    // 没有这一步，失败会静默回到旧版本，用户完全不知道发生过什么。
    // 原来的「版本号变了就庆祝」保留作兜底（手动安装新版本也会触发）。
    {
        const QString curVer = QString::fromLatin1(kc::kVersionString);
        QSettings appState(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
        const QString lastShown = appState.value(QStringLiteral("update/lastShownVersion")).toString();
        const QString pendingTarget = kc::update::UpdateService::consumeUpdatePending();
        bool announced = false;
        if (!pendingTarget.isEmpty()) {
            announced = true;
            if (!curVer.isEmpty() && pendingTarget == curVer) {
                // 🔴 新进程启动后对 pending 版本做对照：相等 = 上一次更新重启链路
                //    完整成功（脚本换装 + 拉起新版本都 OK）；不相等 = 更新没完成。
                kc::diag::SessionLog::instance().append(
                    QDateTime::currentDateTime(), QStringLiteral("INFO"),
                    QStringLiteral("更新 · 新进程启动 · 待重启版本 %1 == 当前版本 %2 → 庆祝成功")
                        .arg(pendingTarget, curVer));
                QTimer::singleShot(350, &shell, [&shell, curVer] {
                    kc::ui::celebrateFlashSuccess(&shell);
                    kc::ui::ThemedMessageBox::information(
                        &shell, QStringLiteral("更新成功"),
                        QStringLiteral("已更新到 v%1\n\n感谢一直以来的支持 —— 欢迎体验新功能与修复。")
                            .arg(curVer));
                });
            } else {
                kc::diag::SessionLog::instance().append(
                    QDateTime::currentDateTime(), QStringLiteral("WARN"),
                    QStringLiteral("更新 · 新进程启动 · 待重启版本 %1 != 当前版本 %2 → 更新未完成")
                        .arg(pendingTarget, curVer));
                QTimer::singleShot(350, &shell, [&shell, curVer, pendingTarget] {
                    kc::ui::ThemedMessageBox::warning(
                        &shell, QStringLiteral("更新未完成"),
                        QStringLiteral("更新到 v%1 没有完成，当前仍是 v%2。\n\n"
                                       "请到官网重新下载安装包，或稍后再试。")
                            .arg(pendingTarget, curVer));
                });
            }
        }
        if (!announced && !curVer.isEmpty() && !lastShown.isEmpty() && lastShown != curVer) {
            QTimer::singleShot(350, &shell, [&shell, curVer] {
                kc::ui::celebrateFlashSuccess(&shell);
                kc::ui::ThemedMessageBox::information(
                    &shell, QStringLiteral("升级成功"),
                    QStringLiteral("已升级到 v%1\n\n感谢一直以来的支持 —— 欢迎体验新功能与修复。")
                        .arg(curVer));
            });
        }
        appState.setValue(QStringLiteral("update/lastShownVersion"), curVer);
    }

    // 强制更新闸门：服务端 forceUpdate=1 且本机落后时，阻断窗要求升级；
    // 发现非强制更新时，软提示条（MainShell 状态栏上方滑出，不阻断操作）。
    // KC_SKIP_UPDATE=1 可整体跳过（CI / 截图探针）。
    if (qEnvironmentVariable("KC_SKIP_UPDATE").compare(QLatin1String("1"), Qt::CaseInsensitive) != 0) {
        kc::ui::runUpdateCheck(shell.centralWidget(),
                               kc::ui::UpdateCheckMode::SilentForceOnly);
    }


    // 环境检测（异步，不阻塞 UI）
    if (kc::AppSettings::current().envCheckEnabled) {
        auto* envSvc = new kc::security::EnvReportService(&shell);
        auto* envDriver = new EnvCheckDriver(envSvc, &shell);
        envDriver->start();
    }

    // 探针执行
    if (!themePackProbe.isEmpty()) {
        kc::config::ThemePack pack;
        if (kc::config::findBuiltinThemePack(themePackProbe, &pack)) {
            // applyThemePackToSettings 只写 settings.json；ThemeManager 只认自己内存里的
            // m_dark/m_accent，不会自动跟读 —— 必须先把 accent 重新灌进去再 apply()。
            kc::config::applyThemePackToSettings(pack);
            kc::ui::ThemeManager::instance().setAccent(
                QColor(kc::AppSettings::current().accentColor));
            kc::ui::ThemeManager::instance().setDark(kc::ui::ThemeManager::instance().isDark());
            if (qApp) kc::ui::ThemeManager::instance().apply(*qApp);
        }
    }
    if (!tabProbe.isEmpty()) shell.setActiveTab(tabProbe, true);
    for (const QString& k : navPages) shell.navigateTo(k);
    if (!scatterProbe.isEmpty()) {
        if (auto* p = shell.findChild<kc::ui::MtkFlashPage*>())
            p->loadScatterFile(scatterProbe);
    }
    if (!xmlProbePaths.isEmpty()) {
        if (auto* ep = shell.findChild<kc::ui::EdlFlashPage*>()) {
            // EdlFlashPage 新版会暴露 loadFirmwareXmlPaths；兼容旧接口经 edlWindow() 的已删除，
            // 这里用 QMetaObject 软调用以兼容过渡期。
            QMetaObject::invokeMethod(ep, "loadFirmwareXmlPaths",
                                      Q_ARG(QStringList, xmlProbePaths));
        }
    }
    if (flashHistoryProbe) {
        QTimer::singleShot(400, &shell, [&shell] {
            kc::ui::FlashHistoryDialog dlg(&shell);
            if (dlg.exec() != QDialog::Accepted) qApp->quit();
        });
    }
    // 探针：--subscription-dialog（非模态打开订阅操作窗，配合 --dump-ui 输出）
    // 订阅页删除后，「续费 / 兑换 / 试用 / 订单」全在这个窗里，CI 必须能验收它还在。
    bool subscriptionDialogProbe = false;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--subscription-dialog") == 0) subscriptionDialogProbe = true;
    }
    // 探针：--cloud-guide（非模态打开「云端引导」向导，配合 --dump-ui 验收）
    bool cloudGuideProbe = false;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--cloud-guide") == 0) cloudGuideProbe = true;
    }
    // 探针：--log-demo（往 EDL 页日志视图注入一组代表性行，配合 --screenshot 预览
    // 日志样式）—— 看密集内容下的区段带 / 成败行 / 警告条，只为验收，真机路径不受影响。
    bool logDemoProbe = false;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--log-demo") == 0) logDemoProbe = true;
    }
    if (logDemoProbe) {
        // 内嵌 EDL 窗是懒构建的（goto 页时才花 ~1~3s），这里轮询直到它建好再灌。
        auto attempts = std::make_shared<int>(0);
        auto inject = [&shell]() {
            const auto views = shell.findChildren<kc::ui::LogView*>();
            if (views.isEmpty()) return false;
            for (kc::ui::LogView* view : views) {
                view->appendSection(QStringLiteral("连接设备 · SM6150 / UFS"));
                view->appendInfo(QStringLiteral("sahara 握手成功，firehose 已载入内存"));
                view->beginOperation(QStringLiteral("刷写 boot（LUN 0 · 扇区 786432）"));
                view->appendOperation(QStringLiteral("刷写 boot"), true);
                view->beginOperation(QStringLiteral("刷写 system（1/12）"));
                view->appendOperation(QStringLiteral("刷写 system"), true);
                view->appendSuccess(QStringLiteral("GPT 读取完成，共 86 个分区"));
                view->appendWarning(QStringLiteral("保护分区 userdata / metadata 已跳过"));
                view->beginOperation(QStringLiteral("刷写 vendor_dlkm（3/12）"));
                view->appendOperation(QStringLiteral("刷写 vendor_dlkm"), false);
                view->appendError(QStringLiteral("loader 回 NAK：扇区 1835008 写入校验失败"));
                view->appendDetail(QStringLiteral("<rawprogram>  sector=1835008  num_partition_sectors=65536  readback_verify=true"));
                view->appendFooter(QStringLiteral("刷写完成 11/12 · 用时 2m14s"));
            }
            return true;
        };
        auto* poll = new QTimer(&shell);
        QObject::connect(poll, &QTimer::timeout, &shell, [poll, inject, attempts] {
            if (inject() || ++*attempts >= 40) poll->stop();   // 最多轮询 ~6s
        });
        poll->start(150);
    }

    // 探针：--fortune（非模态打开「今日刷机黄历」，配合 --dump-ui / 人肉验收）
    bool fortuneProbe = false;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--fortune") == 0) fortuneProbe = true;
    }
    if (fortuneProbe) {
        QTimer::singleShot(700, &shell, [&shell] {
            auto* dlg = new kc::ui::FortuneDialog(&shell);
            dlg->setAttribute(Qt::WA_DeleteOnClose);
            dlg->show();
        });
    }

    if (cloudGuideProbe) {
        QTimer::singleShot(700, &shell, [&shell] {
            // 父窗给 shell：生命周期跟随外壳，--dump-ui shell 能找到它（截图那种
            // 聚合对 WA_TranslucentBackground 的游离对话框依然不吃，靠 dump-ui 验收）。
            auto* dlg = new kc::ui::CloudGuideDialog(
                swt::edl::StorageType::Ufs, [](const QString&) {}, &shell);
            dlg->setAttribute(Qt::WA_DeleteOnClose);
            dlg->show();
        });
    }

    if (subscriptionDialogProbe) {
        QTimer::singleShot(700, &shell, [&shell] {
            if (auto* dlg = shell.createSubscriptionDialogForProbe()) dlg->show();
        });
    }

    if (dumpUi) {
        // 1.6s 对本地服务够用，但连公网（握手 + 套餐请求）经常还没回来；
        // 探针默认放宽到 6s，可用 KC_DUMP_UI_DELAY_MS 覆盖。
        const int dumpDelay = qEnvironmentVariableIntValue("KC_DUMP_UI_DELAY_MS") > 0
            ? qEnvironmentVariableIntValue("KC_DUMP_UI_DELAY_MS") : 6000;
        QTimer::singleShot(dumpDelay, &shell, [&shell, dumpShell] {
            auto* stack = shell.findChild<QStackedWidget*>();
            QWidget* page = stack ? stack->currentWidget() : nullptr;
            if (dumpShell) page = &shell;
            // 订阅窗 / 云端引导窗探针：窗口不是模态，直接在 shell 的子对象里找它。
            if (dumpShell) {
                for (QWidget* w : shell.findChildren<QWidget*>()) {
                    if (w->isVisible() && (w->inherits("kc::ui::SubscriptionDialog")
                                        || w->inherits("kc::ui::CloudGuideDialog")
                                        || w->inherits("kc::ui::FortuneDialog"))) {
                        page = w;
                        break;
                    }
                }
            }
            if (!page) {
                std::printf("[ui] page=<none>\n");
                std::fflush(stdout);
                qApp->quit();
                return;
            }
            const auto emitText = [](const char* kind, const QString& text) {
                if (text.trimmed().isEmpty()) return;
                std::printf("[%s] %s\n", kind, text.trimmed().toUtf8().constData());
            };
            std::printf("[ui] page=%s\n", dumpShell ? "shell"
                                                          : page->objectName().toUtf8().constData());
            for (QLabel* l : page->findChildren<QLabel*>()) {
                if (l->isVisible()) emitText("label", l->text());
            }
            for (QPushButton* b : page->findChildren<QPushButton*>()) {
                if (b->isVisible()) emitText("button", b->text());
            }
            for (QLineEdit* e : page->findChildren<QLineEdit*>()) {
                if (e->isVisible()) emitText("input", e->placeholderText());
            }
            std::fflush(stdout);
            qApp->quit();
        });
    }
    if (!screenshotPath.isEmpty()) {
        QTimer::singleShot(900, &shell, [screenshotPath, &shell] {
            QDir().mkpath(QFileInfo(screenshotPath).absolutePath());
            shell.grab().save(screenshotPath);
            qApp->quit();
        });
    }

    const int ret = app.exec();
    return ret;
}
