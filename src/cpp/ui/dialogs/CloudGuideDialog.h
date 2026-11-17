#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  CloudGuideDialog —— 「云端引导」（官方固件提取向导）。
//
//  两件事，都围绕「先拿到官方固件，再从本地提取引导」：
//    ① 官方固件获取途径（云端目录）：
//       目录由服务器 /api/v2/firmware/catalog 下发 —— 只有「品牌/机型 → 官方
//       渠道链接」，**不含固件、不含引导文件本体**。服务器拉不到时用内置清单
//       兜底（kc::cloud::builtinFirmwareCatalog）。每条目都只是跳转官方页面。
//    ② 从官方固件一键提取（纯本地）：
//       选择用户自己的官方固件包所在目录 → 扫描 firehose 候选
//       （*.melf / *.elf / *.mbn）并识别欧加 OPPO VIP 包
//       （DevprgProgrammer*.melf + Digest_DDR.bin + Sign_DDR.bin）→
//       「应用」回填到 EDL 页的引导程序框；VIP 包自动走 OPPO VIP 流程。
//
//  🔴 合规口径（2026-10-20 的结论，别改回去）：
//     KunClient 不提供、不分发任何厂商引导文件 / 固件本体；来源必须是
//     「手机对应机型对应版本的官方固件包」；引导文件只在用户自己的机器上
//     从用户自己的官方固件里提取。合理使用，尊重厂商知识产权。
// ─────────────────────────────────────────────────────────────────────────────

#include "core/Types.h"
#include "kc/cloud/FirmwareCatalog.h"
#include "ui/dialogs/AnimatedDialog.h"

#include <QString>
#include <QStringList>
#include <QVector>

#include <functional>

class QLabel;
class QListWidget;
class QPushButton;
class QVBoxLayout;
class QWidget;
class QShowEvent;

namespace kc::net { class ApiClient; }

namespace kc::ui {

class CloudGuideDialog : public AnimatedDialog {
    Q_OBJECT

public:
    /// @param storage  当前 EDL 页选择的存储类型（VIP 包发现按 UFS / eMMC 区分）。
    /// @param onApplyProgrammer  「应用」回调：拿到最终选定的引导程序路径。
    ///        回填 + VIP 自动识别由调用方（setProgrammerPath）完成。
    explicit CloudGuideDialog(swt::edl::StorageType storage,
                              std::function<void(const QString& programmerPath)> onApplyProgrammer,
                              QWidget* parent = nullptr);
    ~CloudGuideDialog() override;

    /// 内部使用：后台扫描结果经 QueuedConnection 回到这里（不能放 private，
    /// queued functor 在类外的 ScanRunnable 里创建）。
    void showScanResults(const QString& directory,
                         const QStringList& candidates,
                         const QVector<qint64>& sizes,
                         bool vipFound,
                         const swt::edl::OplusVipPackage& vipPackage,
                         const QString& vipError);

    /// 内部使用：把目录拉取结果渲染进对话框（内置清单兜底）。单测直接喂结果。
    void applyCatalog(bool ok, const QString& error,
                      const QVector<kc::cloud::FirmwareCatalogEntry>& entries,
                      const QString& updatedAt);

private slots:
    /// 重新拉取云端目录（目录可能随时被服务器更新）。
    void refreshCatalog();
    /// 「选择官方固件目录…」：选目录 → 后台扫描 → 铺结果区。
    void chooseFirmwareDirectory();
    /// 应用扫描结果里选中的 firehose 候选。
    void applySelectedCandidate();
    /// 应用识别到的 OPPO VIP 包（programmer 路径）。
    void applyVipPackage();

private:
    /// 首次显示时拉一次目录（不放构造函数：单测会建窗但不 show）。
    void showEvent(QShowEvent* event) override;

    void buildCatalogCard(QVBoxLayout* root);
    void buildExtractCard(QVBoxLayout* root);
    /// 已是会话态则直接 GET，否则先尽力握手再 GET（失败也照样试，公开端点）。
    void startCatalogFetch();
    /// GET /api/v2/firmware/catalog → 解析 → 铺条目；失败回退内置清单。
    void requestCatalog(quint64 generation);
    void setCatalogStatus(const QString& text);
    void clearCatalogEntries();
    void addCatalogEntryRow(const kc::cloud::FirmwareCatalogEntry& entry);

    swt::edl::StorageType m_storage;
    std::function<void(const QString&)> m_onApplyProgrammer;

    // ── 云端目录卡 ─────────────────────────────────────────────────────────
    kc::net::ApiClient* m_api = nullptr;
    quint64 m_generation = 0;             ///< 过期响应丢弃（与 CloudDriverPage 同口径）
    QWidget* m_catalogHost = nullptr;     ///< 条目行的容器（清空重建）
    QVBoxLayout* m_catalogLayout = nullptr;
    QLabel* m_catalogStatus = nullptr;    ///< 「更新于 … · N 条」/ 错误/兜底说明
    QPushButton* m_refreshButton = nullptr;
    int m_entryCount = 0;

    // ── 提取向导卡 ─────────────────────────────────────────────────────────
    QPushButton* m_chooseButton = nullptr;
    QLabel* m_scanHint = nullptr;         ///< 扫描进度 / 结果摘要 / 空态说明
    QWidget* m_resultHost = nullptr;      ///< VIP 包块 + 候选列表的容器
    QVBoxLayout* m_resultLayout = nullptr;
    QLabel* m_vipInfo = nullptr;
    QPushButton* m_vipApplyButton = nullptr;
    QListWidget* m_candidates = nullptr;  ///< 候选 firehose（按文件名排序）
    QPushButton* m_applySelectedButton = nullptr;
    QLabel* m_emptyHint = nullptr;        ///< 空态说明（三件套 / 完整包指引）
    QStringList m_candidatePaths;         ///< 与 m_candidates 行一一对应
    swt::edl::OplusVipPackage m_vipPackage;
    bool m_scanning = false;

    bool m_catalogRequested = false;      ///< 只自动拉一次，重复 show 不重发
};

} // namespace kc::ui
