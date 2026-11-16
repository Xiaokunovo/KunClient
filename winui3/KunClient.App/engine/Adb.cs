// ─────────────────────────────────────────────────────────────────────────────
//  Adb —— adb 高层 API（AndroidTools / AppManager / FileTransfer / ScreenMirror /
//          CommandConsole / Shortcuts 页共用）。全部经 ProcessRunner 调 adb.exe。
//  约定：所有方法返回中文原因（直接可展示）+ 结果；adb 不存在时所有方法返回「未找到 adb」。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Text.RegularExpressions;

namespace KunClient.WinUI.Engine;

/// <summary>设备简要信息（从 `adb devices -l` 解析）。</summary>
public sealed record AdbDevice(string Serial, string Model = "", string Device = "", string Product = "");

internal sealed class Adb
{
    private readonly ProcessRunner _runner = new();

    /// <summary>日志行事件（页面订阅 → 灌进日志文本框）。</summary>
    public event Action<string>? OnLine { add => _runner.OnLine += value; remove => _runner.OnLine -= value; }

    private static string? Exe => PlatformTools.AdbPath();
    public bool IsAvailable => Exe is not null;

    /// <summary>adb 缺失时的统一提示。</summary>
    public const string MissingMessage =
        "未找到 adb（请把平台工具放到 KunClientState\\cache\\platform-tools，或设置环境变量 KUNCLIENT_ADB）";

    // ── 基础 ──────────────────────────────────────────────────────────────

    public async Task<ProcessResult> RawAsync(IReadOnlyList<string> args, TimeSpan? timeout = null)
    {
        string? exe = Exe;
        if (exe is null) return new ProcessResult(-1, "", MissingMessage);
        return await _runner.RunAsync(exe, args, AppContext.BaseDirectory, timeout ?? TimeSpan.FromSeconds(30));
    }

    /// <summary>列出已连接设备（剔除 offline / unauthorized）。</summary>
    public async Task<List<AdbDevice>> ListDevicesAsync()
    {
        ProcessResult r = await RawAsync(new[] { "devices", "-l" }, TimeSpan.FromSeconds(8));
        if (!r.Ok) return new List<AdbDevice>();

        var list = new List<AdbDevice>();
        foreach (string line in r.Stdout.Split('\n'))
        {
            string trimmed = line.Trim();
            if (trimmed.Length == 0 || trimmed.StartsWith("List of", StringComparison.Ordinal)) continue;
            if (!trimmed.Contains("device", StringComparison.Ordinal) ||
                trimmed.Contains("offline", StringComparison.Ordinal)) continue;

            // 格式：SERIAL\tdevice product:x model:y device:z transport_id:1
            //   adb -l 输出 serial 后会有一排对齐空格，先 TrimStart 再判断 rest 起始词
            int tab = trimmed.IndexOfAny(new[] { ' ', '\t' });
            if (tab <= 0) continue;
            string serial = trimmed[..tab];
            string rest = trimmed[(tab + 1)..].TrimStart();
            if (!rest.StartsWith("device", StringComparison.Ordinal)) continue;

            string model = Getkv(rest, "model:");
            string device = Getkv(rest, "device:");
            string product = Getkv(rest, "product:");
            list.Add(new AdbDevice(serial, model, device, product));
        }
        return list;
    }

    private static string Getkv(string line, string key)
    {
        int i = line.IndexOf(key, StringComparison.Ordinal);
        if (i < 0) return string.Empty;
        int start = i + key.Length;
        int end = line.IndexOf(' ', start);
        return (end < 0 ? line[start..] : line[start..end]).Trim();
    }

    public async Task<string> GetSerialAsync()
    {
        ProcessResult r = await RawAsync(new[] { "get-serialno" }, TimeSpan.FromSeconds(5));
        return r.Ok ? r.Stdout.Trim() : string.Empty;
    }

    public async Task<string> GetStateAsync()
    {
        ProcessResult r = await RawAsync(new[] { "get-state" }, TimeSpan.FromSeconds(5));
        return r.Ok ? r.Stdout.Trim() : string.Empty;
    }

    public async Task<string> GetPropAsync(string key)
    {
        ProcessResult r = await RawAsync(new[] { "shell", "getprop", key }, TimeSpan.FromSeconds(8));
        return r.Ok ? r.Stdout.Trim() : string.Empty;
    }

    public async Task<IReadOnlyDictionary<string, string>> GetAllPropsAsync()
    {
        ProcessResult r = await RawAsync(new[] { "shell", "getprop" }, TimeSpan.FromSeconds(15));
        var map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        var rx = new Regex(@"^\[(?<key>[^\]]+)\]:\s*\[(?<val>[^\]]*)\]");
        foreach (string line in r.Stdout.Split('\n'))
        {
            Match m = rx.Match(line.Trim());
            if (m.Success) map[m.Groups["key"].Value] = m.Groups["val"].Value;
        }
        return map;
    }

    /// <summary>设备属性快照（给「设备信息」卡片：品牌/型号/系统版本/安全补丁/Build）。</summary>
    public async Task<Dictionary<string, string>> DeviceSnapshotAsync()
    {
        IReadOnlyDictionary<string, string> p = await GetAllPropsAsync();
        string[] keys =
        {
            "ro.product.brand", "ro.product.manufacturer", "ro.product.model", "ro.product.device",
            "ro.build.version.release", "ro.build.version.sdk", "ro.build.display.id",
            "ro.build.fingerprint", "ro.build.version.security_patch",
            "ro.vendor.build.security_patch", "persist.sys.timezone", "ro.product.cpu.abi",
            "ro.hardware", "gsm.version.baseband", "ro.product.locale", "ro.bootloader",
        };
        var snap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (string k in keys)
            if (p.TryGetValue(k, out string? v) && v.Length > 0) snap[k] = v;
        return snap;
    }

    public async Task<bool> RebootAsync(string mode = "")
    {
        List<string> args = new() { "reboot" };
        if (!string.IsNullOrEmpty(mode)) args.Add(mode);   // bootloader / recovery / fastboot
        ProcessResult r = await RawAsync(args, TimeSpan.FromSeconds(10));
        return r.Ok;
    }

    // ── 安装 / 卸载 / 包管理 ──────────────────────────────────────────────

    /// <summary>安装 APK（-r 覆盖安装）。</summary>
    public async Task<ProcessResult> InstallAsync(string apkPath)
    {
        if (!File.Exists(apkPath)) return new ProcessResult(-1, "", "文件不存在：" + apkPath);
        return await RawAsync(new[] { "install", "-r", apkPath }, TimeSpan.FromMinutes(10));
    }

    public async Task<ProcessResult> UninstallAsync(string package)
        => await RawAsync(new[] { "uninstall", package }, TimeSpan.FromMinutes(2));

    public async Task<ProcessResult> ForceStopAsync(string package)
        => await RawAsync(new[] { "shell", "am", "force-stop", package }, TimeSpan.FromSeconds(10));

    public async Task<ProcessResult> ClearDataAsync(string package)
        => await RawAsync(new[] { "shell", "pm", "clear", package }, TimeSpan.FromSeconds(15));

    /// <summary>第三方包列表（-3）。每行一个包名。</summary>
    public async Task<List<string>> ThirdPartyPackagesAsync()
    {
        ProcessResult r = await RawAsync(new[] { "shell", "pm", "list", "packages", "-3" }, TimeSpan.FromSeconds(20));
        var list = new List<string>();
        foreach (string line in r.Stdout.Split('\n'))
        {
            string t = line.Trim();
            if (t.StartsWith("package:", StringComparison.Ordinal)) list.Add(t[8..]);
        }
        return list;
    }

    /// <summary>全部已安装包（-f，带路径；用于「导出已装 APK」）。</summary>
    public async Task<Dictionary<string, string>> AllPackagesWithPathAsync()
    {
        ProcessResult r = await RawAsync(new[] { "shell", "pm", "list", "packages", "-f" }, TimeSpan.FromSeconds(20));
        var map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        var rx = new Regex(@"^package:(?<path>[^\s]+)=(?<name>[^\s]+)");
        foreach (string line in r.Stdout.Split('\n'))
        {
            Match m = rx.Match(line.Trim());
            if (m.Success) map[m.Groups["name"].Value] = m.Groups["path"].Value;
        }
        return map;
    }

    public async Task<ProcessResult> StartActivityAsync(string package, string activity)
        => await RawAsync(new[] { "shell", "am", "start", "-n", package + "/" + activity }, TimeSpan.FromSeconds(10));

    // ── 文件 ──────────────────────────────────────────────────────────────

    /// <summary>推送本地文件到设备（自动按文件大小给足超时）。</summary>
    public async Task<ProcessResult> PushAsync(string localPath, string remotePath, long bytes = 0)
    {
        if (!File.Exists(localPath)) return new ProcessResult(-1, "", "文件不存在：" + localPath);
        int timeoutSec = (int)Math.Clamp((bytes > 0 ? bytes : new FileInfo(localPath).Length) / (512 * 1024) + 30, 30, 600);
        return await RawAsync(new[] { "push", localPath, remotePath }, TimeSpan.FromSeconds(timeoutSec));
    }

    public async Task<ProcessResult> PullAsync(string remotePath, string localPath)
        => await RawAsync(new[] { "pull", remotePath, localPath }, TimeSpan.FromMinutes(10));

    public async Task<ProcessResult> ListDirectoryAsync(string remotePath)
        => await RawAsync(new[] { "shell", "ls", "-la", remotePath }, TimeSpan.FromSeconds(10));

    public async Task<ProcessResult> MakeDirectoryAsync(string remotePath)
        => await RawAsync(new[] { "shell", "mkdir", "-p", remotePath }, TimeSpan.FromSeconds(8));

    public async Task<ProcessResult> DeleteAsync(string remotePath)
        => await RawAsync(new[] { "shell", "rm", "-rf", remotePath }, TimeSpan.FromSeconds(10));

    // ── 日志 / 输入 / 截图 ────────────────────────────────────────────────

    public async Task<ProcessResult> LogcatDumpAsync()
        => await RawAsync(new[] { "logcat", "-d", "-v", "brief", "-t", "200" }, TimeSpan.FromSeconds(15));

    public async Task<bool> TapAsync(int x, int y)
        => (await RawAsync(new[] { "shell", "input", "tap", x.ToString(), y.ToString() }, TimeSpan.FromSeconds(5))).Ok;

    public async Task<bool> KeyEventAsync(int keyCode)
        => (await RawAsync(new[] { "shell", "input", "keyevent", keyCode.ToString() }, TimeSpan.FromSeconds(5))).Ok;

    public async Task<bool> InputTextAsync(string text)
        => (await RawAsync(new[] { "shell", "input", "text", text }, TimeSpan.FromSeconds(5))).Ok;

    /// <summary>设备截图 → PNG 字节（exec-out 二进制直通，不落临时文件）。</summary>
    public async Task<byte[]?> ScreenshotPngAsync()
    {
        string? exe = Exe;
        if (exe is null) return null;
        return await _runner.RunBinaryAsync(exe, new[] { "exec-out", "screencap", "-p" },
            AppContext.BaseDirectory, TimeSpan.FromSeconds(15));
    }

    /// <summary>root 可写 / system 可读状态探测。</summary>
    public async Task<(bool SuAvailable, string Output)> CheckRootAsync()
    {
        ProcessResult r = await RawAsync(new[] { "shell", "su", "-c", "id" }, TimeSpan.FromSeconds(10));
        return (r.Ok && r.Stdout.Contains("uid=0", StringComparison.Ordinal), r.Text);
    }

    // ── 包管理（AppManager 页） ──────────────────────────────────────────

    /// <summary>列出包（showSystem=true 含系统包，第三方带代号 -3 过滤）。</summary>
    public async Task<List<string>> ListPackagesAsync(bool showSystem)
    {
        string[] args = showSystem
            ? new[] { "shell", "pm", "list", "packages" }
            : new[] { "shell", "pm", "list", "packages", "-3" };
        ProcessResult r = await RawAsync(args, TimeSpan.FromSeconds(30));

        var list = new List<string>();
        if (!r.Ok) return list;
        foreach (string rawLine in r.Stdout.Split('\n'))
        {
            string line = rawLine.Trim();
            if (!line.StartsWith("package:", StringComparison.Ordinal)) continue;
            string pkg = line[8..].Trim();
            if (pkg.Length > 0) list.Add(pkg);
        }
        return list;
    }

    /// <summary>读包的 versionName（dumpsys package &lt;pkg&gt; | grep versionName）。</summary>
    public async Task<string> GetPackageVersionAsync(string package)
    {
        ProcessResult r = await RawAsync(new[]
        {
            "shell", $"dumpsys package {package} | grep versionName"
        }, TimeSpan.FromSeconds(30));
        if (!r.Ok) return string.Empty;

        foreach (string rawLine in r.Stdout.Split('\n'))
        {
            int eq = rawLine.IndexOf('=');
            if (eq < 0) continue;
            string v = rawLine[(eq + 1)..].Trim();
            if (v.Length > 0) return v;
        }
        return string.Empty;
    }

    /// <summary>提取 APK 路径（pm path &lt;pkg&gt;，输出 package:/path/to/base.apk）。</summary>
    public async Task<string> GetPackageApkPathAsync(string package)
    {
        ProcessResult r = await RawAsync(new[] { "shell", "pm", "path", package }, TimeSpan.FromSeconds(10));
        if (!r.Ok) return string.Empty;
        foreach (string rawLine in r.Stdout.Split('\n'))
        {
            string line = rawLine.Trim();
            if (line.StartsWith("package:", StringComparison.Ordinal))
                return line[8..].Trim();
        }
        return string.Empty;
    }

    /// <summary>执行任意 shell（调用方拼命令；供控制台用）。</summary>
    public async Task<ProcessResult> ShellAsync(string command, TimeSpan? timeout = null)
        => await RawAsync(new[] { "shell", command }, timeout ?? TimeSpan.FromSeconds(30));
}
