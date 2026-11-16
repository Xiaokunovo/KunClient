#include "ui/widgets/ConfettiOverlay.h"

#include "kc/config/AppSettings.h"

#include <QFile>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QPointer>
#include <QRandomGenerator>
#include <QElapsedTimer>
#include <QSettings>
#include <QThread>
#include <QTimer>
#include <QCoreApplication>

#ifdef Q_OS_WIN
#include <windows.h>
#endif

#include <algorithm>
#include <cmath>
#include <vector>

namespace kc::ui {

// ─────────────────────────────────────────────────────────────────────────────
//  宠物经验落盘：QSettings("KunAwa", "KunClient") / pet/xp
//  为什么不放 AppSettings（settings.json）：这是「养宠物」的私有状态，
//  不是工具行为配置，混进 settings.json 会让迁移/导出语义变脏。
// ─────────────────────────────────────────────────────────────────────────────
namespace {
constexpr const char* kPetXpKey = "pet/xp";
constexpr int kXpPerFeed = 3;
constexpr int kXpPerLevel = 25;

QSettings petSettings()
{
    return QSettings(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
}
} // namespace

int petXp()
{
    return petSettings().value(QLatin1String(kPetXpKey), 0).toInt();
}

int petLevel()
{
    return petXp() / kXpPerLevel + 1;
}

int petXpToNextLevel()
{
    return kXpPerLevel - (petXp() % kXpPerLevel);
}

int petFeed(int amount)
{
    QSettings st = petSettings();
    const int next = std::max(0, st.value(QLatin1String(kPetXpKey), 0).toInt() + amount);
    st.setValue(QLatin1String(kPetXpKey), next);
    return next;
}

// ─────────────────────────────────────────────────────────────────────────────
//  粒子
// ─────────────────────────────────────────────────────────────────────────────
namespace {

struct Particle {
    qreal x = 0;
    qreal y = 0;
    qreal vx = 0;
    qreal vy = 0;
    qreal size = 6;
    qreal angle = 0;
    qreal angularVelocity = 0;
    qreal wobblePhase = 0;
    qreal wobbleSpeed = 0;
    QColor color;
    bool round = false;
};

const QColor kConfettiPalette[] = {
    QColor(0xFF4D8D), QColor(0xFFD84D), QColor(0x3DFFB2),
    QColor(0x4DD7FF), QColor(0xB36BFF), QColor(0xFF8A3D),
    QColor(0x7CFF6B), QColor(0xFF6BB5),
};

class ConfettiOverlay : public QWidget {
public:
    explicit ConfettiOverlay(QWidget* host)
        : QWidget(host)
    {
        // 关键：不吃鼠标事件 —— 庆祝是「添头」，不能碰刷机按钮的命中区。
        setAttribute(Qt::WA_TransparentForMouseEvents, true);
        setAttribute(Qt::WA_NoSystemBackground, true);
        setAttribute(Qt::WA_TranslucentBackground, true);
        setFocusPolicy(Qt::NoFocus);
        setGeometry(host->rect());

        const int w = std::max(1, width());
        const int n = std::clamp(w * 90 / 1280, 70, 130);   // 宽窗多放一点，窄窗不糊脸
        auto* rng = QRandomGenerator::global();
        m_particles.reserve(n);
        for (int i = 0; i < n; ++i) {
            Particle p;
            p.x = rng->bounded(0, w);
            p.y = -rng->bounded(0, 240) - 20;               // 从屏幕上方飘进来
            p.vx = (rng->bounded(1000) / 500.0 - 1.0) * 1.6;
            p.vy = rng->bounded(22, 46) / 10.0;             // 2.2 ~ 4.6
            p.size = rng->bounded(45, 110) / 10.0;          // 4.5 ~ 11
            p.angle = rng->bounded(0, 360);
            p.angularVelocity = (rng->bounded(1000) / 500.0 - 1.0) * 6.0;
            p.wobblePhase = rng->bounded(0, 628) / 100.0;
            p.wobbleSpeed = 0.04 + rng->bounded(0, 60) / 1000.0;
            p.color = kConfettiPalette[rng->bounded(int(sizeof(kConfettiPalette) / sizeof(kConfettiPalette[0])))];
            p.round = rng->bounded(4) == 0;
            m_particles.push_back(p);
        }

        m_timer = new QTimer(this);
        connect(m_timer, &QTimer::timeout, this, [this] { tick(); });
        m_timer->start(16);
        m_elapsed.start();
    }

protected:
    void paintEvent(QPaintEvent*) override
    {
        QPainter p(this);
        p.setRenderHint(QPainter::Antialiasing, true);
        // 整体在最后 0.6s 渐出
        const qint64 life = m_elapsed.elapsed();
        const qreal fade = life > 2400 ? std::max<qreal>(0.0, 1.0 - (life - 2400) / 600.0) : 1.0;
        for (const Particle& it : m_particles) {
            QColor c = it.color;
            c.setAlphaF(c.alphaF() * fade);
            p.save();
            p.translate(it.x, it.y);
            p.rotate(it.angle);
            p.setPen(Qt::NoPen);
            p.setBrush(c);
            if (it.round) {
                p.drawEllipse(QRectF(-it.size / 2, -it.size / 2, it.size, it.size));
            } else {
                p.drawRoundedRect(QRectF(-it.size / 2, -it.size / 3.2, it.size, it.size / 1.6), 2.0, 2.0);
            }
            p.restore();
        }
    }

private:
    void tick()
    {
        const qint64 life = m_elapsed.elapsed();
        const qreal dt = 1.0;   // 按 60fps 帧计
        for (Particle& p : m_particles) {
            p.wobblePhase += p.wobbleSpeed;
            p.x += p.vx + std::sin(p.wobblePhase) * 0.9 * dt;
            p.y += p.vy * dt;
            p.vy += 0.055 * dt;      // 重力：越掉越快，但上限靠初值夹住
            p.angle += p.angularVelocity * dt;
        }
        update();
        if (life > 3000) {
            m_timer->stop();
            deleteLater();
        }
    }

    std::vector<Particle> m_particles;
    QTimer* m_timer = nullptr;
    QElapsedTimer m_elapsed;
};

// 提示音：静态持有字节 —— PlaySound(SND_MEMORY, SND_ASYNC) 返回后缓冲区
// 必须继续活到播完，static 是最简单的"活到进程结束"。约 47 KB，值得。
void playChime()
{
#ifdef Q_OS_WIN
    static QByteArray wav = [] {
        QFile f(QStringLiteral(":/sounds/chime.wav"));
        return f.open(QIODevice::ReadOnly) ? f.readAll() : QByteArray();
    }();
    if (wav.isEmpty()) return;
    PlaySoundW(reinterpret_cast<LPCWSTR>(wav.constData()), nullptr,
               SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
#endif
}

} // namespace

// 实际落地：假定已在 UI 线程（celebrateFlashSuccess 负责切线程）。
static void celebrateNow(QWidget* hostWindow)
{
    if (!hostWindow || hostWindow->isMinimized() || !hostWindow->isVisible()) {
        playChime();
        return;
    }
    auto* overlay = new ConfettiOverlay(hostWindow);
    overlay->raise();
    overlay->show();
    playChime();
}

void celebrateFlashSuccess(QWidget* hostWindow)
{
    if (!kc::AppSettings::current().flashCelebration) return;

    // 先喂宠物（QSettings 线程安全，哪个线程都行；哪怕没有窗口可以放彩带，
    // 也要让「阿鲲」长一口）。
    petFeed(kXpPerFeed);

    if (QThread::currentThread() == QCoreApplication::instance()->thread()) {
        celebrateNow(hostWindow);
        return;
    }
    // 工作线程：彩带浮层必须回 UI 线程创建（QWidget 不是线程安全的）。
    QPointer<QWidget> guard(hostWindow);
    QMetaObject::invokeMethod(QCoreApplication::instance(), [guard] {
        celebrateNow(guard.data());
    }, Qt::QueuedConnection);
}

} // namespace kc::ui
