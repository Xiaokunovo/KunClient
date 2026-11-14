using Microsoft.UI.Xaml.Controls;

namespace KunClient.WinUI.Views;

public sealed partial class AndroidToolsPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "安卓工具",
        "adb / fastboot 常用工具（mock 骨架）",
        new ToolSection("设备",
            new ToolAction("查询设备信息", "品牌：小米 · 型号：Pad 6 · 系统：14（模拟）"),
            new ToolAction("重启到 recovery", "已发送 reboot recovery（模拟）")),
        new ToolSection("系统",
            new ToolAction("获取 logcat", "logcat 已保存到日志目录（模拟）"),
            new ToolAction("截图保存", "已保存到 Pictures/KunClient（模拟）")),
        new ToolSection("内核",
            new ToolAction("刷入 boot.img", "fastboot flash boot 完成（模拟）", RequiresConfirm: true),
            new ToolAction("锁机（禁止 OEM 解锁）", "oem-lock 完成（模拟）", RequiresConfirm: true)));

    public AndroidToolsPage() { Content = new ToolPageHost(Spec).Build(); }
}

public sealed partial class Y700RootPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "一键 Root",
        "基于 NDM 引导 + 内核补丁（mock 骨架）",
        new ToolSection("准备",
            new ToolAction("校验资源", "资源校验：全部 OK（mock）"),
            new ToolAction("检测设备", "设备：Y700-20250618 / boot=1（模拟）")),
        new ToolSection("执行",
            new ToolAction("一键 Root", "已写入引导到 boot，设备即将重启（模拟）", RequiresConfirm: true),
            new ToolAction("恢复原版", "设备已恢复原版 boot（模拟）", RequiresConfirm: true)));

    public Y700RootPage() { Content = new ToolPageHost(Spec).Build(); }
}

public sealed partial class Y700DownloadPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "固件下载",
        "NDM 下载所选固件（mock 骨架）",
        new ToolSection("资源",
            new ToolAction("刷新固件目录", "固件目录：12 个包（模拟）"),
            new ToolAction("下载所选", "开始 NDM 下载：fw-202511.zip（模拟）")),
        new ToolSection("解压",
            new ToolAction("解压已下载", "已解压到固件目录（模拟）")));

    public Y700DownloadPage() { Content = new ToolPageHost(Spec).Build(); }
}

public sealed partial class ScreenMirrorPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "投屏",
        "scrcpy 投屏到本机（mock 骨架）",
        new ToolSection("scrcpy",
            new ToolAction("检查 scrcpy 资源", "scrcpy.exe 已就位（模拟）"),
            new ToolAction("开始投屏", "投屏已启动（模拟）"),
            new ToolAction("停止投屏", "投屏已停止（模拟）")));

    public ScreenMirrorPage() { Content = new ToolPageHost(Spec).Build(); }
}

public sealed partial class AppManagerPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "应用管理",
        "列出已安装应用并批量操作（mock 骨架）",
        new ToolSection("列表",
            new ToolAction("刷新应用列表", "已安装：142 个应用（模拟）"),
            new ToolAction("导出已装包", "已导出到 APK 备份目录（模拟）")),
        new ToolSection("操作",
            new ToolAction("卸载选中应用", "已卸载 3 个应用（模拟）", RequiresConfirm: true)));

    public AppManagerPage() { Content = new ToolPageHost(Spec).Build(); }
}

public sealed partial class FileTransferPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "文件传输",
        "设备 / 本机 双向传输（mock 骨架）",
        new ToolSection("查看",
            new ToolAction("刷新设备文件", "/sdcard：248 项（模拟）")),
        new ToolSection("传输",
            new ToolAction("推送到设备", "已推送到 /sdcard/Download（模拟）"),
            new ToolAction("从设备拉取", "已拉取到本机目录（模拟）")));

    public FileTransferPage() { Content = new ToolPageHost(Spec).Build(); }
}

public sealed partial class CloudDriverPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "云端驱动",
        "核显 / 平台驱动云端库（mock 骨架）",
        new ToolSection("安装",
            new ToolAction("检查并安装驱动", "已安装：Qualcomm UFS 驱动 v1.2（模拟）"),
            new ToolAction("卸载云端驱动", "已卸载（模拟）", RequiresConfirm: true)),
        new ToolSection("校验",
            new ToolAction("校验驱动签名", "驱动签名 OK（模拟）")));

    public CloudDriverPage() { Content = new ToolPageHost(Spec).Build(); }
}

public sealed partial class ShortcutsPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "快捷指令",
        "常用指令一键执行（mock 骨架）",
        new ToolSection("指令",
            new ToolAction("新增快捷指令", "已新增：一键 Root（模拟）"),
            new ToolAction("执行快捷指令", "快捷指令完成：一键 Root（模拟）", RequiresConfirm: true)),
        new ToolSection("编辑",
            new ToolAction("编辑快捷指令", "快捷指令已保存（模拟）")));

    public ShortcutsPage() { Content = new ToolPageHost(Spec).Build(); }
}
