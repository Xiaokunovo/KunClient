// ─────────────────────────────────────────────────────────────────────────────
//  SettingsStore —— 应用设置（Windows LocalSettings 持久化；与 Qt KunClient.ini 同语义口径）
//    · 读写：theme / operation.autoReboot / operation.keepUserData
//    · 小米 FDL 进入 EDL 的三条命令：xiaomiEdlReadCommand / xiaomiEdlWriteCommand / xiaomiEdlEdlCommand
//    · 写一次后立即落盘；defaults 与 Qt AppSettings 一致
// ─────────────────────────────────────────────────────────────────────────────
using Windows.Storage;

namespace KunClient.WinUI.Engine;

internal static class SettingsStore
{
    private static ApplicationDataContainer Local => ApplicationData.Current.LocalSettings;

    public static string? GetString(string key, string? fallback = null)
        => Local.Values.TryGetValue(key, out object? value) && value is string s && s.Length > 0 ? s : fallback;

    public static bool GetBool(string key, bool fallback)
        => Local.Values.TryGetValue(key, out object? value) && value is bool b ? b : fallback;

    public static int GetInt(string key, int fallback)
        => Local.Values.TryGetValue(key, out object? value) && value is int i ? i : fallback;

    public static void Set(string key, string value) => Local.Values[key] = value;
    public static void Set(string key, bool value) => Local.Values[key] = value;
    public static void Set(string key, int value) => Local.Values[key] = value;

    // ── 小米 FDL 默认命令（对齐 Qt AppSettings）──────────────────
    public const string XiaomiReadCommand = "xiaomiEdlReadCommand";
    public const string XiaomiWriteCommand = "xiaomiEdlWriteCommand";
    public const string XiaomiEdlCommand = "xiaomiEdlEdlCommand";

    public static string GetXiaomiReadCommand() => GetString(XiaomiReadCommand, "token")!;
    public static string GetXiaomiWriteCommand() => GetString(XiaomiWriteCommand, "stage")!;
    public static string GetXiaomiEdlCommand() => GetString(XiaomiEdlCommand, "oem edl")!;
}
