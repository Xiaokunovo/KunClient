using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml;

namespace KunClient.WinUI.Views;

/// <summary>
/// 概览（设备主页）——WinUI 3 试点页：Hero 设备卡 + 快捷入口 + 三组指标。
/// 业务端（探测 / 分区 / 命令）改走 C++ 引擎桥（见 winui3/README.md §2），本页先提供静态骨架。
/// </summary>
public sealed partial class OverviewPage : Page
{
    public OverviewPage()
    {
        InitializeComponent();
    }

    private void QuickAction_Click(object sender, RoutedEventArgs e)
    {
        // TODO(批次2): 接入 DeviceDetector / EdlWorker 桥后，快捷动作直接触发对应流程。
    }
}
