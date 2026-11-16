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

    /// <summary>
    /// 设置目录解析一次：优先 %LOCALAPPDATA%\KunClient；若该目录对进程不可写
    /// （部分受管环境 / 安全软件会拦截），依次回退到 Roaming、程序目录、临时目录，
    /// 保证主题、刷机选项等设置仍能持久化。
    /// </summary>
    private static readonly Lazy<string> DirLazy = new(ResolveDir, isThreadSafe: true);

    private static string Dir => DirLazy.Value;

    private static string FilePath => Path.Combine(Dir, "kunclient-settings.json");

    private static string ResolveDir()
    {
        string local = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "KunClient");
        string[] candidates =
        {
            local,
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "KunClient"),
            Path.Combine(AppContext.BaseDirectory, "data"),
            Path.Combine(Path.GetTempPath(), "KunClient"),
        };

        foreach (string dir in candidates)
        {
            try
            {
                Directory.CreateDirectory(dir);
                string probe = Path.Combine(dir, ".write-probe");
                File.WriteAllText(probe, "1");
                File.Delete(probe);

                // 旧位置已有设置（且可读）：迁移到当前可写目录，避免「读旧写新」分裂
                string oldFile = Path.Combine(local, "kunclient-settings.json");
                string newFile = Path.Combine(dir, "kunclient-settings.json");
                if (!string.Equals(dir, local, StringComparison.OrdinalIgnoreCase) &&
                    File.Exists(oldFile) && !File.Exists(newFile))
                {
                    try { File.Copy(oldFile, newFile); } catch { }
                }
                return dir;
            }
            catch { }
        }

        return local;   // 全部不可写：沿用旧路径（Save 静默失败，不影响主流程）
    }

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
        catch { /* 写失败静默：设置不丢主流程，读路径仍有默认值 */ }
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

    // ── 彩蛋 / 趣味（Qt AppSettings petEnabled / appearance）──────────────────

    public const string PetEnabled = "pet/enabled";
    public const string PetXp = "pet/xp";
    public const string FlashSound = "sound/flash";


    public static bool GetPetEnabled()   => GetBool(PetEnabled, true);
    public static int GetPetXp()         => GetInt(PetXp, 0);
    public static bool GetFlashSound()   => GetBool(FlashSound, true);

    public static void SetPetEnabled(bool v)     => Set(PetEnabled, v);
    public static void SetPetXp(int v)           => Set(PetXp, v);
    public static void SetFlashSound(bool v)     => Set(FlashSound, v);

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
