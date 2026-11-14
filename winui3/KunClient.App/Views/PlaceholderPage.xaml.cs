using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace KunClient.WinUI.Views;

/// <summary>
/// 重写占位页：标题取自导航项 Tag；正式页面按 README.md 的迁移顺序逐个落地。
/// </summary>
public sealed partial class PlaceholderPage : Page
{
    public PlaceholderPage()
    {
        InitializeComponent();
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        if (e.Parameter is string key)
        {
            PageTitle.Text = KeyToTitle(key);
            PageTag.Text = $"键：{key}";
        }
    }

    private static string KeyToTitle(string key) => key switch
    {
        "EdlFlash"       => "Qualcomm EDL",
        "FastbootFlash"  => "FASTBOOT",
        "Payload"        => "Payload",
        "OnePlusFlash"   => "欧加线刷",
        "XiaomiFastboot" => "小米线刷",
        "VisualFlash"    => "可视刷写",
        "MtkFlash"       => "MTK",
        "BatchFlash"     => "批量刷机",
        "AndroidTools"   => "安卓工具",
        "Y700Root"       => "一键 Root",
        "Y700Download"   => "固件下载",
        "ScreenMirror"   => "投屏",
        "AppManager"     => "应用管理",
        "FileTransfer"   => "文件传输",
        "CommandConsole" => "命令行",
        "Shortcuts"      => "快捷指令",
        "CloudDriver"    => "云端驱动",
        "Settings"       => "设置",
        "About"          => "关于",
        _                => key,
    };
}
