// ─────────────────────────────────────────────────────────────────────────────
//  Scrcpy —— 投屏（scrcpy 外部进程管理）
//  scrcpy 由安装器/平台工具缓存提供；只做定位 + 启动/停止，不碰它的协议。
// ─────────────────────────────────────────────────────────────────────────────
using System.Diagnostics;

namespace KunClient.WinUI.Engine;

internal sealed class Scrcpy
{
    private Process? _proc;

    public bool IsAvailable => PlatformTools.ScrcpyPath() is not null;
    public const string MissingMessage =
        "未找到 scrcpy（请把 scrcpy 放到 KunClientState\\cache\\platform-tools，或设置 KUNCLIENT_SCRCPY）";

    /// <summary>启动投屏。serverOptions 为透传参数（如 "--max-size=1024 --video-bit-rate=8M"）。</summary>
    public bool Start(string serverOptions = "--max-size=1024 --video-bit-rate=8M --no-audio")
    {
        string? exe = PlatformTools.ScrcpyPath();
        if (exe is null) return false;

        Stop();
        var psi = new ProcessStartInfo
        {
            FileName = exe,
            Arguments = serverOptions,
            UseShellExecute = false,
            CreateNoWindow = false,
            WorkingDirectory = Path.GetDirectoryName(exe) ?? AppContext.BaseDirectory,
        };
        try
        {
            _proc = Process.Start(psi);
            return _proc is not null;
        }
        catch { return false; }
    }

    public void Stop()
    {
        if (_proc is null || _proc.HasExited) { _proc = null; return; }
        try { _proc.Kill(entireProcessTree: true); } catch { /* 已退出 */ }
        _proc = null;
    }

    public bool IsRunning => _proc is not null && !_proc.HasExited;
}
