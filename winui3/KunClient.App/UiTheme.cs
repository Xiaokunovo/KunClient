using Microsoft.UI.Xaml;

namespace KunClient.WinUI;

/// <summary>
/// 主题感知的资源查找。
/// 代码动态创建控件时不能直接用 Application.Current.Resources[key]：
/// 它按 Application.RequestedTheme（系统主题）取值，和界面根元素的实际主题
/// 不一致时会出现「暗色界面 + 浅色字」的不可读组合。
/// 用法：UiTheme.Res["TextPrimaryBrush"]
/// </summary>
internal static class UiTheme
{
    public static readonly Resolver Res = new();

    public static bool IsDark()
    {
        var root = (Application.Current as App)?.CurrentWindow?.Content as FrameworkElement;
        if (root is null) return Application.Current.RequestedTheme == ApplicationTheme.Dark;

        // 先看显式设置（页面可能在挂载前就被创建，此时 ActualTheme 还是 Default）
        if (root.RequestedTheme == ElementTheme.Dark) return true;
        if (root.RequestedTheme == ElementTheme.Light) return false;

        return root.ActualTheme == ElementTheme.Dark ||
               (root.ActualTheme == ElementTheme.Default &&
                Application.Current.RequestedTheme == ApplicationTheme.Dark);
    }

    internal sealed class Resolver
    {
        public object this[string key]
        {
            get
            {
                string themeKey = IsDark() ? "Dark" : "Light";

                foreach (ResourceDictionary merged in Application.Current.Resources.MergedDictionaries)
                {
                    foreach (var pair in merged.ThemeDictionaries)
                    {
                        if (pair.Key is not string name || name != themeKey) continue;
                        if (pair.Value is not ResourceDictionary themeDictionary) continue;
                        foreach (var entry in themeDictionary)
                        {
                            if (entry.Key is string entryKey && entryKey == key) return entry.Value;
                        }
                    }
                }

                return Application.Current.Resources[key];   // 非主题资源（CardCorner / 标题样式等）
            }
        }
    }
}
