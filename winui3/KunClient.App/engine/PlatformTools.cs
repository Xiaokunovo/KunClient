// ─────────────────────────────────────────────────────────────────────────────
//  PlatformTools —— adb / fastboot / scrcpy 路径定位（对齐 Qt PlatformToolsManager 口径）
//    优先级：环境变量（KUNCLIENT_ADB / KUNCLIENT_FASTBOOT / KUNCLIENT_SCRCPY）
//          → %LOCALAPPDATA%\KunClientState\cache\platform-tools（此前已下载过）
//          → 应用 exe 同目录（安装器会带）
//          → PATH → System32
//    校验：文件存在 + 所需伴生 DLL 也在同目录（否则 0xC0000135）。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;

namespace KunClient.WinUI.Engine;

internal static class PlatformTools
{
    private static readonly string StateCacheDir =
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                     "KunClientState", "cache", "platform-tools");

    private static string? ResolveExe(string envVar, string exeName)
    {
        // 1) 环境变量显式覆盖
        string? env = Environment.GetEnvironmentVariable(envVar);
        if (!string.IsNullOrWhiteSpace(env) && File.Exists(env)) return env;

        // 2) 程序同目录 tools/（安装器/开发版密钥一路用这口径）
        string appDirRoot = Path.GetDirectoryName(AppContext.BaseDirectory) ?? AppContext.BaseDirectory;
        string[] appRoots = { AppContext.BaseDirectory, Path.Combine(appDirRoot, "tools"),
                              Path.Combine(appDirRoot, "..", "..", "tools"),
                              Path.Combine(appDirRoot, "..", "..", "..", "tools"),
                              Path.Combine(appDirRoot, "..", "..", "..", "..", "tools") };
        foreach (string root in appRoots)
        {
            string candidate = Path.Combine(root, exeName);
            if (File.Exists(candidate)) return candidate;
        }

        // 3) 状态目录缓存（Qt 版也下载到这里）
        string cached = Path.Combine(StateCacheDir, exeName);
        if (File.Exists(cached)) return cached;

        // 3) exe 同目录（安装器自带）
        string appDir = Path.Combine(AppContext.BaseDirectory, exeName);
        if (File.Exists(appDir)) return appDir;

        // 4) PATH
        string? onPath = FindOnPath(exeName);
        if (onPath is not null) return onPath;

        // 5) System32
        string sys32 = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), exeName);
        if (File.Exists(sys32)) return sys32;

        return null;
    }

    private static string? FindOnPath(string exeName)
    {
        string? pathEnv = Environment.GetEnvironmentVariable("PATH");
        if (string.IsNullOrEmpty(pathEnv)) return null;
        foreach (string raw in pathEnv.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            try
            {
                string candidate = Path.Combine(raw.Trim(), exeName);
                if (File.Exists(candidate)) return candidate;
            }
            catch { /* 无效 PATH 项跳过 */ }
        }
        return null;
    }

    /// <summary>adb.exe 完整路径；找不到返回 null（页面显示「未找到 adb / 请先安装平台工具」）。</summary>
    public static string? AdbPath()
        => ResolveExe("KUNCLIENT_ADB", "adb.exe") ?? ResolveExe("KUNCLIENT_ADB", "adb");

    /// <summary>fastboot.exe 完整路径；找不到返回 null。</summary>
    public static string? FastbootPath()
        => ResolveExe("KUNCLIENT_FASTBOOT", "fastboot.exe") ?? ResolveExe("KUNCLIENT_FASTBOOT", "fastboot");

    /// <summary>scrcpy.exe 完整路径；找不到返回 null。</summary>
    public static string? ScrcpyPath()
        => ResolveExe("KUNCLIENT_SCRCPY", "scrcpy.exe") ?? ResolveExe("KUNCLIENT_SCRCPY", "scrcpy");

    /// <summary>scrcpy-server（投屏协议核心）：与 scrcpy.exe 同目录的 scrcpy-server。</summary>
    public static string? ScrcpyServerPath()
    {
        string? exe = ScrcpyPath();
        if (exe is null) return null;
        string server = Path.Combine(Path.GetDirectoryName(exe)!, "scrcpy-server");
        return File.Exists(server) ? server : null;
    }

    /// <summary>检测 adb 必需的伴生 DLL 是否齐全（缺 AdbWinApi/AdbWinUsbApi 会 0xC0000135）。</summary>
    public static (bool Ok, string? MissingDll) CheckAdbDependencies(string adbPath)
    {
        string dir = Path.GetDirectoryName(adbPath)!;
        string[] required = { "AdbWinApi.dll", "AdbWinUsbApi.dll" };
        foreach (string dll in required)
            if (!File.Exists(Path.Combine(dir, dll))) return (false, dll);
        return (true, null);
    }

    /// <summary>平台工具是否就位（adb 通常是最小要求）。</summary>
    public static bool IsReady => AdbPath() is not null;

    /// <summary>平台工具缓存目录（供设置页显示/打开）。</summary>
    public static string CacheDirectory => StateCacheDir;
}
