// ─────────────────────────────────────────────────────────────────────────────
//  ProcessRunner —— 统一的子进程执行器（adb / fastboot / scrcpy 走这里）
//    · 异步、带超时、可取消、stdout/stderr 分开收；行式事件回调供日志页订阅
//    · 二进制 stdout（screencap）走 RunBinaryAsync（直接返回字节）
//    · 环境变量 KUNCLIENT_ADB / KUNCLIENT_FASTBOOT / KUNCLIENT_SCRCPY 可覆盖路径
// ─────────────────────────────────────────────────────────────────────────────
using System.Diagnostics;
using System.Text;

namespace KunClient.WinUI.Engine;

/// <summary>一次子进程执行的结果。</summary>
public sealed record ProcessResult(int ExitCode, string Stdout, string Stderr)
{
    public bool Ok => ExitCode == 0;
    public string Text => (Stdout + "\n" + Stderr).Trim();
}

internal sealed class ProcessRunner
{
    /// <summary>行式日志事件（用于把 adb/fastboot 输出实时灌进页面日志）。</summary>
    public event Action<string>? OnLine;

    private CancellationTokenSource? _cts;

    /// <summary>执行命令（utf-8 文本输出）。超时默认 30s；返回 stdout/stderr/退出码。</summary>
    public async Task<ProcessResult> RunAsync(
        string fileName,
        IReadOnlyList<string> arguments,
        string? workingDirectory = null,
        TimeSpan? timeout = null,
        CancellationToken cancellationToken = default,
        Encoding? outputEncoding = null)
    {
        var psi = BuildPsi(fileName, arguments, workingDirectory, redirectBinary: false, outputEncoding);
        return await RunCoreAsync(psi, timeout ?? TimeSpan.FromSeconds(30), cancellationToken);
    }

    /// <summary>执行命令（二进制 stdout），例如 adb exec-out screencap -p。</summary>
    public async Task<byte[]?> RunBinaryAsync(
        string fileName,
        IReadOnlyList<string> arguments,
        string? workingDirectory = null,
        TimeSpan? timeout = null,
        CancellationToken cancellationToken = default)
    {
        var psi = BuildPsi(fileName, arguments, workingDirectory, redirectBinary: true, outputEncoding: null);
        return await RunBinaryCoreAsync(psi, timeout ?? TimeSpan.FromSeconds(30), cancellationToken);
    }

    public void Cancel() => _cts?.Cancel();

    private ProcessStartInfo BuildPsi(
        string fileName,
        IReadOnlyList<string> arguments,
        string? workingDirectory,
        bool redirectBinary,
        Encoding? outputEncoding)
    {
        var psi = new ProcessStartInfo
        {
            FileName = fileName,
            WorkingDirectory = workingDirectory ?? Environment.CurrentDirectory,
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true,
            StandardOutputEncoding = outputEncoding ?? (redirectBinary ? null : Encoding.UTF8),
            StandardErrorEncoding = Encoding.UTF8,
        };
        foreach (string a in arguments) psi.ArgumentList.Add(a);
        return psi;
    }

    private async Task<ProcessResult> RunCoreAsync(ProcessStartInfo psi, TimeSpan timeout, CancellationToken ct)
    {
        _cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        _cts.CancelAfter(timeout);

        var stdout = new StringBuilder();
        var stderr = new StringBuilder();
        using var proc = new Process { StartInfo = psi, EnableRaisingEvents = true };
        proc.OutputDataReceived += (_, e) =>
        {
            if (e.Data is null) return;
            lock (stdout) stdout.AppendLine(e.Data);
            OnLine?.Invoke(e.Data);
        };
        proc.ErrorDataReceived += (_, e) =>
        {
            if (e.Data is null) return;
            lock (stderr) stderr.AppendLine(e.Data);
            OnLine?.Invoke("ERR: " + e.Data);
        };
        proc.Start();
        proc.BeginOutputReadLine();
        proc.BeginErrorReadLine();

        try
        {
            await proc.WaitForExitAsync(_cts.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            try { proc.Kill(entireProcessTree: true); } catch { /* 已退出 */ }
            return new ProcessResult(-1, stdout.ToString(), "操作已取消或超时（" + timeout.TotalSeconds + "s）");
        }

        return new ProcessResult(proc.ExitCode, stdout.ToString(), stderr.ToString());
    }

    private async Task<byte[]?> RunBinaryCoreAsync(ProcessStartInfo psi, TimeSpan timeout, CancellationToken ct)
    {
        _cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        _cts.CancelAfter(timeout);

        using var proc = new Process { StartInfo = psi, EnableRaisingEvents = true };
        var outStream = new MemoryStream();
        proc.Start();
        var errTask = Task.Run(() => proc.StandardError.ReadToEnd());
        try
        {
            await proc.StandardOutput.BaseStream.CopyToAsync(outStream, 81920, _cts.Token).ConfigureAwait(false);
            await proc.WaitForExitAsync(_cts.Token).ConfigureAwait(false);
            return outStream.ToArray();
        }
        catch (OperationCanceledException)
        {
            try { proc.Kill(entireProcessTree: true); } catch { /* 已退出 */ }
            _ = errTask;
            return null;
        }
    }
}
