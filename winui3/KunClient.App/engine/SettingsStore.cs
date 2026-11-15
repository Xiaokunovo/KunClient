// ─────────────────────────────────────────────────────────────────────────────
//  SettingsStore —— 应用设置（JSON 文件持久化；与 Qt KunClient.ini 同语义口径）
//    · 此处故意不用 Windows.Storage.ApplicationData：本机 Win11 26300 更新后
//      在未打包（unpackaged）场景下 LocalSettings 调用会抛 COM 异常 —— 改用
//      本地 FolderPath 下的 kunclient-settings.json，避免和 WindowsAppSDK 耦合。
//    · 读路径：kunclient-settings.json → || env KUN*；写路径：原子写 *.tmp + Move
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Text.Json;

namespace KunClient.WinUI.Engine;

internal static class SettingsStore
{
    private static readonly object Sync = new();

    private static string Dir => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "KunClient");

    private static string FilePath => Path.Combine(Dir, "kunclient-settings.json");

    private sealed class Bag
    {
        // 以字符串存储全部键值（与 bool/int 同源），解析时按需转换
        public Dictionary<string, string> Values { get; set; } = new(StringComparer.OrdinalIgnoreCase);
    }

    private static Bag Load()
    {
        try
        {
            string path = FilePath;
            if (!File.Exists(path)) return new Bag();
            string text = File.ReadAllText(path);
            Bag? bag = JsonSerializer.Deserialize<Bag>(text, JsonOptions);
            return bag ?? new Bag();
        }
        catch { return new Bag(); }
    }

    private static void Save(Bag bag)
    {
        try
        {
            string dir = Dir;
            Directory.CreateDirectory(dir);
            string tmp = FilePath + ".tmp";
            File.WriteAllText(tmp, JsonSerializer.Serialize(bag, JsonOptions));
            File.Move(tmp, FilePath, overwrite: true);
        }
        catch { /* 设置写失败仅吞掉——主流程已保证不丢数据（下次读仍有默认） */ }
    }

    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        PropertyNameCaseInsensitive = true,
    };

    public static string? GetString(string key, string? fallback = null)
    {
        lock (Sync)
        {
            Bag bag = Load();
            if (bag.Values.TryGetValue(key, out string? value) && value.Length > 0) return value;
            return fallback;
        }
    }

    public static bool GetBool(string key, bool fallback)
    {
        string? s = GetString(key, null);
        if (s is null) return fallback;
        if (bool.TryParse(s, out bool b)) return b;
        return s.Trim() switch { "1" => true, "yes" => true, "on" => true, "true" => true, _ => false };
    }

    public static int GetInt(string key, int fallback)
    {
        string? s = GetString(key, null);
        return int.TryParse(s, out int i) ? i : fallback;
    }

    public static void Set(string key, string value) { lock (Sync) { Bag bag = Load(); bag.Values[key] = value; Save(bag); } }
    public static void Set(string key, bool value) => Set(key, value ? "true" : "false");
    public static void Set(string key, int value) => Set(key, value.ToString());

    // ── 小米 FDL 默认命令（对齐 Qt AppSettings）──────────────────
    public const string XiaomiReadCommand = "xiaomiEdlReadCommand";
    public const string XiaomiWriteCommand = "xiaomiEdlWriteCommand";
    public const string XiaomiEdlCommand = "xiaomiEdlEdlCommand";

    public static string GetXiaomiReadCommand() => GetString(XiaomiReadCommand, "token")!;
    public static string GetXiaomiWriteCommand() => GetString(XiaomiWriteCommand, "stage")!;
    public static string GetXiaomiEdlCommand() => GetString(XiaomiEdlCommand, "oem edl")!;

    // ── 刷机行为开关（对齐 Qt AppSettings::operation/ / edl/ / engine/）──────────
    public const string OpPreFlashBackup = "operation/preFlashBackup";
    public const string OpAutoReboot = "operation/autoReboot";
    public const string OpProtectPartitions = "operation/protectPartitions";
    public const string OpReadVersionInfo = "operation/readVersionInfo";
    public const string OpKeepUserData = "operation/keepUserData";
    public const string OpPostFlashVerify = "edl/postFlashVerify";
    public const string OpEraseSentinelWaitMs = "edl/eraseSentinelWaitMs";
    public const string EngineMtkBaud = "engine/mtkBaud";
    public const string EngineCompatMode = "engine/compatMode";

    public static bool GetPreFlashBackup()     => GetBool(OpPreFlashBackup, false);
    public static bool GetAutoReboot()         => GetBool(OpAutoReboot, false);
    public static bool GetProtectPartitions()  => GetBool(OpProtectPartitions, true);
    public static bool GetReadVersionInfo()    => GetBool(OpReadVersionInfo, true);
    public static bool GetKeepUserData()       => GetBool(OpKeepUserData, false);
    public static string GetPostFlashVerify()  => GetString(OpPostFlashVerify, "sample")!;
    public static int GetEraseSentinelWaitMs() => GetInt(OpEraseSentinelWaitMs, 350);
    public static int GetEngineMtkBaud()       => GetInt(EngineMtkBaud, 115200);
    public static bool GetEngineCompatMode()   => GetBool(EngineCompatMode, false);
}
