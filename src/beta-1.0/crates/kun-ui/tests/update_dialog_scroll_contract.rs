//! 「发现新版本」弹窗更新说明可滚动的契约测试。
//!
//! 用户要求：发现新版本的弹窗的文本需要可以支持滚动。
//! 更新说明（changelog）可能很长，而弹窗高度固定（352px）；之前说明区是一个
//! 固定高度的 Text，超出部分被 clip 裁掉且无法查看。守住：
//! 1. 说明区改成 Flickable + 自动换行 Text，内容高度按文字实际高度撑开，
//!    只有内容超出视口时才 interactive（滚轮 / 触控板 / 拖动滚动）；
//! 2. 右侧配 ThinScrollBar（仅内容超出时显示），content-y 与 Flickable 双向绑定；
//! 3. 原有兜底文案不变（已是最新 / 服务端未提供更新说明）；
//! 4. debug 预览钩子 `KUN_UI_UPDATE_LONG=1` 提供超长更新说明，供截图验收滚动。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

#[test]
fn update_note_area_is_scrollable_when_content_overflows() {
    let dlg = read("ui/UpdateDialog.slint");
    assert!(
        dlg.contains("import { ThinScrollBar } from \"widgets/widgets.slint\";"),
        "UpdateDialog 未导入 ThinScrollBar"
    );
    assert!(dlg.contains("note-flick := Flickable {"), "更新说明区必须用 Flickable 包裹");
    assert!(
        dlg.contains("content-height: Math.max(self.height, note-text.preferred-height + 16px);"),
        "Flickable 的 content-height 必须按说明文字实际高度撑开（至少等于视口高度）"
    );
    assert!(
        dlg.contains("interactive: note-text.preferred-height + 16px > self.height;"),
        "只有内容超出视口时才允许滚动"
    );
    assert!(dlg.contains("note-text := Text {"), "更新说明文字缺少 Text 节点");
    assert!(dlg.contains("wrap: word-wrap;"), "更新说明文字必须自动换行");
    assert!(
        dlg.contains("width: note-flick.width - 28px;"),
        "文字宽度必须跟随 Flickable 宽度（并给右侧滚动条留位）"
    );
    assert!(!dlg.contains("height: parent.height - 16px;"), "不应再用固定高度裁掉溢出文字");
    assert!(dlg.contains("ThinScrollBar {"), "更新说明区缺少细滚动条");
    assert!(dlg.contains("content-height: note-flick.content-height;"), "滚动条未接入内容高度");
    assert!(dlg.contains("viewport-height: note-flick.height;"), "滚动条未接入视口高度");
    assert!(dlg.contains("content-y <=> note-flick.content-y;"), "滚动条与 Flickable 未双向绑定");
    for fallback in ["当前已是最新版本，无需更新。", "服务端未提供更新说明。"] {
        assert!(dlg.contains(fallback), "更新说明兜底文案缺失：{fallback}");
    }
}

#[test]
fn preview_hook_provides_long_update_note() {
    let src = read("src/main.rs");
    assert!(
        src.contains("KUN_UI_UPDATE_LONG"),
        "缺少 debug 预览钩子 KUN_UI_UPDATE_LONG（超长更新说明截图验收用）"
    );
}

#[test]
fn busy_download_state_uses_fixed_progress_card() {
    // 2027-01-01 用户反馈「更新界面下载的时候弹窗很空白很奇怪」：
    // 旧实现把 busy 进度块直接做成外层 VerticalLayout 里的嵌套布局，下载时它跟更新说明区
    // 抢竖直拉伸空间 → 说明区缩成一小截、中间空出一大片；标题还停在「发现新版本」。
    // 现在：进度块 = 固定高度的独立 Rectangle 卡片（84px），外层只有说明区一个可伸缩元素，
    // 标题/副标题切换为「正在更新」文案，底部显示「正在更新，请勿关闭程序」。
    let dlg = read("ui/UpdateDialog.slint");
    assert!(
        !dlg.contains("if root.busy : VerticalLayout"),
        "busy 进度块不能是直接嵌在外层 VerticalLayout 里的嵌套布局（会抢竖直拉伸空间、留下大片空白）"
    );
    assert!(
        dlg.contains("if root.busy : Rectangle {"),
        "busy 进度块应是固定高度的独立 Rectangle 卡片"
    );
    assert!(
        dlg.contains("height: 84px;"),
        "进度卡片应有固定高度（84px），不参与外层竖直拉伸分配"
    );
    assert_eq!(
        dlg.matches("vertical-stretch: 1").count(),
        1,
        "UpdateDialog 外层只允许更新说明区一个 vertical-stretch: 1 元素（避免又出现抢空间）"
    );
    // 标题 / 副标题：下载中不再是「发现新版本」。
    assert!(
        dlg.contains("? \"正在更新\"") && dlg.contains("\"正在更新到 v\" + root.version"),
        "busy 时标题应为「正在更新」、副标题显示「正在更新到 vX」"
    );
    // 进度卡内容：阶段文字 + 大号百分比 + 可见轨道 + 安装提示。
    assert!(
        dlg.contains("background: Theme.track;"),
        "进度条轨道应使用 Theme.track（浅色下 surface-alt 与弹窗底色几乎同色，看不见）"
    );
    assert!(
        dlg.contains("animate width { duration: 160ms; easing: ease-out; }"),
        "进度条填充应有平滑过渡动画"
    );
    assert!(
        dlg.contains("下载完成后自动校验 SHA-256 与数字签名并安装重启"),
        "进度卡缺少安装提示文案"
    );
    // 旧的灰色「正在更新…」禁用按钮不再出现，改为底部状态提示。
    assert!(
        !dlg.contains("text: \"正在更新…\";"),
        "busy 时不应再渲染一个看起来像可点的禁用「正在更新…」按钮"
    );
    assert!(
        dlg.contains("\"正在更新，请勿关闭程序\""),
        "busy 底部应有「正在更新，请勿关闭程序」状态提示"
    );
}