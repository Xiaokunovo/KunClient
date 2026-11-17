#pragma once

//  UpdateCheck —— 更新检查的统一编排：启动时的「静默强制闸门」与「关于」页的「检查更新」。
//
//  为什么收在这里：以前 kc/update/UpdateService 写完后没有任何调用点（AboutPage
//  里的「检查更新」入口随 2.0.6 一起删除了），forceUpdate=1 也拿不到任何落点。
//  一个静态函数服务两种场景，避免两处各写一份（尤其验签/安装路径）。

#include <QWidget>

namespace kc::ui {

enum class UpdateCheckMode {
    /// 启动闸门：有新版本 + forceUpdate=true 才弹窗（其他一律静默）。
    SilentForceOnly,
    /// 用户主动点：都弹（已是最新 / 有可选更新 / 必须更新）。
    Interactive,
};

/// 异步检查更新并按 mode 决定是否弹窗。OK 回到 UI 线程。
void runUpdateCheck(QWidget* parent, UpdateCheckMode mode);

} // namespace kc::ui
