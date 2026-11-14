using Microsoft.UI.Xaml.Controls;

namespace KunClient.WinUI.Views;

public sealed partial class MtkFlashPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "MTK",
        "联发科平台 · 散射表下载（mock 骨架）",
        new ToolSection("设备",
            new ToolAction("枚举 MTK 设备", "MTK 设备：DA:FLASH 13:45:67:89:AB:CD · 握手 OK（模拟）"),
            new ToolAction("读取 scatter 文件", "scatter：130 行 · 12 分区验证通过（模拟）")),
        new ToolSection("下载",
            new ToolAction("刷入 boot", "WRITE_DATA boot 完成（模拟）"),
            new ToolAction("刷入 lk", "WRITE_DATA lk 完成（模拟）"),
            new ToolAction("校验分区表", "分区校验：全部一致（模拟）")),
        new ToolSection("注意",
            new ToolAction("擦除设备", "已擦除（模拟）", RequiresConfirm: true)));

    public MtkFlashPage() { Content = new ToolPageHost(Spec).Build(); }
}

public sealed partial class BatchFlashPage : Page
{
    private static readonly ToolPageSpec Spec = new(
        "批量刷机",
        "同一包多台机器排队刷（mock 骨架）",
        new ToolSection("队列",
            new ToolAction("添加设备", "已加入队列：FA0000001（模拟）"),
            new ToolAction("添加设备", "已加入队列：FA0000002（模拟）"),
            new ToolAction("开始队列", "队列启动：2 台待刷（模拟）"),
            new ToolAction("停止队列", "队列已停止（模拟）")),
        new ToolSection("统计",
            new ToolAction("导出统计", "统计已导出到文档目录（模拟）"),
            new ToolAction("清空队列", "队列已清空（模拟）")));

    public BatchFlashPage() { Content = new ToolPageHost(Spec).Build(); }
}
