#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::Y700Resources —— 随包 Root 资源清单与校验
//
//  资源目录（构建时由 CMake 复制到 exe 旁的 y700root/）：
//    y700root/
//      manifest.json          本目录所有文件的 size + sha256（schema=1）
//      dynamic-root/          四代动态 Root 工具/密钥/管理器 APK
//      gen5-root/             五代 efisp + 2.0.02.083/2.0.11.043 引导 + 双 KMI 模块
//      wuji-root/             无极 abl/efisp + 通用八镜像引导 + 双 KMI 模块
//      loader.melf            四代 Sahara 引导（image id 13）
//      licenses/              KernelSU GPL 文本等
//
//  查找顺序：请求里指定的 resourceRoot → exe 目录\y700root →
//            exe 目录\resources\y700root → %ProgramFiles%\Y700Remote（兼容未随包
//            安装、但机器上装了原工具的情况，路径映射见实现）。
//
//  🔴 所有文件在使用前都必须过 manifest 校验（size + sha256），损坏/被替换即报
//     错停止 —— 这些文件会直接写进设备引导分区，不能"差不多就用"。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/root/RootTypes.h"

#include <QHash>
#include <QString>
#include <QStringList>

#include <functional>

namespace kc::root {

struct ResourceEntry {
    QString path;    ///< 相对资源根，例如 "gen5-root/efisp.efi"
    qint64 size = 0;
    QString sha256;  ///< 小写十六进制
};

class Y700Resources {
public:
    Y700Resources() = default;

    /// 解析资源根目录（不读清单）。找不到返回空串。
    static QString defaultRoot();
    /// 候选目录列表（UI 里给用户展示/换目录用）。
    static QStringList candidateRoots();

    /// 指定根目录并加载 manifest.json。失败写 error。
    bool load(const QString& rootDir, QString* error);
    /// 用 defaultRoot() 加载。
    bool loadDefault(QString* error);

    [[nodiscard]] QString rootDir() const { return m_root; }
    [[nodiscard]] bool loaded() const { return !m_root.isEmpty(); }
    [[nodiscard]] int entryCount() const { return m_entries.size(); }

    /// 相对路径是否在清单里。
    [[nodiscard]] bool contains(const QString& relativePath) const;
    /// 取清单条目（不存在返回 nullptr）。
    [[nodiscard]] const ResourceEntry* entry(const QString& relativePath) const;

    /// 解析文件绝对路径并做 size+sha256 校验（结果缓存）。
    /// 失败返回空串并写 error（"Root 资源缺失"/"Root 资源校验失败：<path>"）。
    QString resolve(const QString& relativePath, QString* error);

    /// 按机型/管理器解析管理器资产（init/ko/apk/kptools/kpimg），并校验。
    /// 成功返回 true；成功时 out 中不需要的字段为空。
    bool resolveManagerAssets(Y700Model model, RootManagerKind manager,
                              RootManagerProfile* out, QString* error);

    /// 全量校验（UI「校验资源」按钮 / 启动自检）。failures 收集失败项。
    /// progress 每完成一个文件回调 (done, total)。
    bool verifyAll(QStringList* failures,
                   const std::function<void(int, int)>& progress = {});

    /// 清空 SHA256 缓存（换目录后调用）。
    void clearCache();

private:
    QString m_root;
    QHash<QString, ResourceEntry> m_entries;   // 相对路径 → 条目
    QHash<QString, bool> m_verified;           // 相对路径 → 已校验通过
};

} // namespace kc::root
