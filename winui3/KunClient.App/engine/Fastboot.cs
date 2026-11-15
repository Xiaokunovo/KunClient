// ─────────────────────────────────────────────────────────────────────────────
//  Fastboot —— fastboot 高层 API（FastbootFlash / XiaomiFastboot / OnePlus 共用）
//  全部经 ProcessRunner 调 fastboot.exe；fastboot 缺失时返回「未找到 fastboot」。
// ─────────────────────────────────────────────────────────────────────────────
using System.Text.RegularExpressions;

namespace KunClient.WinUI.Engine;

public sealed record FastbootDevice(string Serial, string Product = "", bool Unlocked = false,
                                    string Slot = "", string Secure = "");

internal sealed class Fastboot
{
    private readonly ProcessRunner _runner = new();
    public event Action<string>? OnLine { add => _runner.OnLine += value; remove => _runner.OnLine -= value; }

    private static string? Exe => PlatformTools.FastbootPath();
    public bool IsAvailable => Exe is not null;
    public const string MissingMessage =
        "未找到 fastboot（请把平台工具放到 KunClientState\\cache\\platform-tools，或设置 KUNCLIENT_FASTBOOT）";

    public async Task<ProcessResult> RawAsync(IReadOnlyList<string> args, TimeSpan? timeout = null)
    {
        string? exe = Exe;
        if (exe is null) return new ProcessResult(-1, "", MissingMessage);
        return await _runner.RunAsync(exe, args, AppContext.BaseDirectory, timeout ?? TimeSpan.FromSeconds(30));
    }

    /// <summary>设备列表（`fastboot devices -l`）。</summary>
    public async Task<List<FastbootDevice>> ListDevicesAsync()
    {
        ProcessResult r = await RawAsync(new[] { "devices", "-l" }, TimeSpan.FromSeconds(8));
        var list = new List<FastbootDevice>();
        foreach (string line in r.Stdout.Split('\n'))
        {
            string t = line.Trim();
            if (t.Length == 0) continue;
            int tab = t.IndexOfAny(new[] { ' ', '\t' });
            if (tab <= 0) continue;
            string serial = t[..tab];
            list.Add(new FastbootDevice(serial));
        }
        return list;
    }

    public async Task<string> GetvarAsync(string variable)
    {
        ProcessResult r = await RawAsync(new[] { "getvar", variable }, TimeSpan.FromSeconds(10));
        // fastboot 把 getvar 输出写到 stderr（而不是 stdout）—— 两边都解析
        string text = r.Text;
        int marker = text.IndexOf(variable, StringComparison.OrdinalIgnoreCase);
        if (marker >= 0)
        {
            string rest = text[(marker + variable.Length)..].Trim();
            rest = rest.TrimStart(':', '=', ' ');
            int nl = rest.IndexOfAny(new[] { '\r', '\n' });
            return (nl < 0 ? rest : rest[..nl]).Trim();
        }
        return text.Trim();
    }

    /// <summary>getvar all → 键值表（全部走 stderr 解析）。</summary>
    public async Task<Dictionary<string, string>> GetvarAllAsync()
    {
        ProcessResult r = await RawAsync(new[] { "getvar", "all" }, TimeSpan.FromSeconds(20));
        var map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        var rx = new Regex(@"^\s*\((?<slot>boot_[ab]|recovery|vbmeta|dtbo)[^)]*:(?<key>[^\(\)]+)\)");
        foreach (string line in r.Text.Split('\n'))
        {
            int idx = line.IndexOf(':');
            if (idx <= 0) continue;
            string key = line[..idx].Trim();
            string val = line[(idx + 1)..].Trim();
            // 去掉可能的括号段：(boot_a) ... 或 (bootloader) ...
            if (key.StartsWith("(", StringComparison.Ordinal) && val.Contains(')'))
            {
                int close = val.IndexOf(')');
                string inner = val[..close];
                if (inner.Length > 0) { key = inner; val = val[(close + 1)..].Trim(); }
            }
            key = key.Trim('(', ')', ' ');
            if (key.Length > 0) map[key] = val;
        }
        return map;
    }

    public async Task<ProcessResult> FlashAsync(string partition, string imagePath, TimeSpan? timeout = null)
        => await RawAsync(new[] { "flash", partition, imagePath }, timeout ?? TimeSpan.FromMinutes(30));

    public async Task<ProcessResult> EraseAsync(string partition)
        => await RawAsync(new[] { "erase", partition }, TimeSpan.FromMinutes(5));

    public async Task<ProcessResult> RebootAsync(string mode = "")
    {
        List<string> args = new() { "reboot" };
        if (!string.IsNullOrEmpty(mode)) args.Add(mode);   // bootloader / fastboot
        return await RawAsync(args, TimeSpan.FromSeconds(10));
    }

    public async Task<ProcessResult> SetActiveSlotAsync(string slot)   // "a" / "b"
        => await RawAsync(new[] { "--set-active=" + slot }, TimeSpan.FromSeconds(10));

    public async Task<ProcessResult> FlashingUnlockAsync()
        => await RawAsync(new[] { "flashing", "unlock" }, TimeSpan.FromMinutes(5));

    public async Task<ProcessResult> FlashingLockAsync()
        => await RawAsync(new[] { "flashing", "lock" }, TimeSpan.FromMinutes(5));

    public async Task<ProcessResult> OemUnlockAsync()
        => await RawAsync(new[] { "oem", "unlock" }, TimeSpan.FromMinutes(5));

    public async Task<ProcessResult> FormatAsync(string partition)
        => await RawAsync(new[] { "format", partition }, TimeSpan.FromMinutes(10));

    public async Task<ProcessResult> UpdateAsync(string zipPath)
        => await RawAsync(new[] { "update", zipPath }, TimeSpan.FromMinutes(60));

    /// <summary>device-info / unlocked 状态（`getvar unlocked`）。</summary>
    public async Task<bool?> IsUnlockedAsync()
    {
        ProcessResult r = await RawAsync(new[] { "getvar", "unlocked" }, TimeSpan.FromSeconds(10));
        string t = r.Text.ToLowerInvariant();
        if (t.Contains("yes") || t.Contains("true")) return true;
        if (t.Contains("no") || t.Contains("false")) return false;
        return null;
    }
}
