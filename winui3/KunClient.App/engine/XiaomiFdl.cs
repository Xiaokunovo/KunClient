// ─────────────────────────────────────────────────────────────────────────────
//  XiaomiFdl —— 小米 FDL 进入 EDL 引擎（对齐 Qt XiaomiEdlPage / FdlAuthDialog 口径）
//    · fastboot getvar unlocked → 已解锁：直接 oem edl
//    · 未解锁：getvar <xiaomiEdlReadCommand（默认 token）> → blob → 外部签名
//      → sig 十六进制/Base64 解析为字节 → 写临时 bin → fastboot stage <bin> → 删临时文件
//      → fastboot oem edl → 以"出现新 9008 COM 口"为唯一成功判据（fastboot 退出码不可信）
//    · token blob 为只读复制，sig 由用户粘贴（本工具不算签名）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.IO.Ports;
using System.Text;
using System.Text.RegularExpressions;

namespace KunClient.WinUI.Engine;

internal static class XiaomiFdl
{
    public sealed record ProbeResult(bool FastbootFound, string? Serial, bool? Unlocked, string RawUnlocked);

    /// <summary>fastboot 设备探测 + unlocked 状态。</summary>
    public static async Task<ProbeResult> ProbeAsync()
    {
        var fastboot = new Fastboot();
        var devices = await fastboot.ListDevicesAsync();
        if (devices.Count == 0)
            return new ProbeResult(false, null, null, "");

        var d = devices[0];
        var r = await fastboot.RawAsync(new[] { "getvar", "unlocked" }, TimeSpan.FromSeconds(10));
        string raw = r.Text;
        bool? unlocked = null;
        Match m = Regex.Match(raw, @"unlocked\s*[:=]\s*(yes|no|true|false|1|0)", RegexOptions.IgnoreCase);
        if (m.Success)
        {
            string v = m.Groups[1].Value.ToLowerInvariant();
            unlocked = v is "yes" or "true" or "1";
        }
        return new ProbeResult(true, d.Serial, unlocked, raw.Replace("\n", " ").Trim());
    }

    /// <summary>读取 token blob（getvar &lt;command&gt;）。失败返回 null。</summary>
    public static async Task<string?> ReadTokenBlobAsync(string readCommand = "token")
    {
        var fastboot = new Fastboot();
        var r = await fastboot.RawAsync(new[] { "getvar", readCommand }, TimeSpan.FromSeconds(20));
        string text = r.Text;

        // 输出里找 "<cmd>: <blob>"（去掉 (bootloader) 前缀后找 key:）
        foreach (string rawLine in text.Split('\n'))
        {
            string line = rawLine.Trim();
            if (line.StartsWith("(bootloader)", StringComparison.OrdinalIgnoreCase))
                line = line[12..].Trim();

            int idx = line.IndexOf(':');
            if (idx <= 0) continue;
            string key = line[..idx].Trim();
            string value = line[(idx + 1)..].Trim();
            if (string.Equals(key, readCommand, StringComparison.OrdinalIgnoreCase) && value.Length > 16)
                return value;
        }

        // 宽松兜底：整个输出去掉 (bootloader) 行前缀后，取最长一行十六进制
        string best = "";
        foreach (string rawLine in text.Split('\n'))
        {
            string line = rawLine.Trim();
            if (line.StartsWith("(bootloader)", StringComparison.OrdinalIgnoreCase)) line = line[12..].Trim();
            var mHex = Regex.Match(line, @"[0-9a-fA-F]{32,}");
            if (mHex.Success && mHex.Value.Length > best.Length) best = mHex.Value;
        }
        return best.Length > 0 ? best : null;
    }

    /// <summary>解析 sig（十六进制或 Base64）为字节；失败返回 null。</summary>
    public static byte[]? ParseSig(string text)
    {
        string compact = string.Concat(text.Where(c => !char.IsWhiteSpace(c) && c != '-' && c != ':'));
        if (compact.Length == 0) return null;

        // 纯 hex（偶数长度）→ hex decode
        if (compact.Length % 2 == 0 && Regex.IsMatch(compact, @"\A[0-9a-fA-F]+\z"))
        {
            byte[] data = new byte[compact.Length / 2];
            for (int i = 0; i < data.Length; i++)
                data[i] = Convert.ToByte(compact.Substring(i * 2, 2), 16);
            return data;
        }

        // Base64 / Base64URL → bytes
        try
        {
            string normalized = compact.Replace('-', '+').Replace('_', '/');
            switch (normalized.Length % 4) { case 2: normalized += "=="; break; case 3: normalized += "="; break; }
            return Convert.FromBase64String(normalized);
        }
        catch { return null; }
    }

    /// <summary>stage + oem edl（<paramref name="preBins"/> 任务是把 sig 写成临时 bin）。</summary>
    public static async Task<(bool Ok, string Log)> StageAndEnterAsync(byte[] sig, string writeCommand = "stage", string edlCommand = "oem edl")
    {
        var fastboot = new Fastboot();
        var log = new StringBuilder();
        var args = edlCommand.Split(' ', StringSplitOptions.RemoveEmptyEntries);

        // ① stage：写临时 bin 然后 stage；只含 sig 字节（不含 blob，对齐 Qt 实机结论）
        string temp = Path.Combine(Path.GetTempPath(), $"kun-xiaomi-fdl-{DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()}.bin");
        try
        {
            await File.WriteAllBytesAsync(temp, sig);
            log.AppendLine($"写临时 sig（{sig.Length} 字节）：{temp}");

            string[] stageArgs = new[] { writeCommand }.Concat(new[] { temp }).ToArray();
            log.AppendLine("$ fastboot " + string.Join(" ", stageArgs));
            ProcessResult stage = await fastboot.RawAsync(stageArgs, TimeSpan.FromMinutes(2));
            log.AppendLine(stage.Text.Trim());
            // 退出码不可信（Qt 实机验证：成功时也常常非 0），不判死，看 9008 是否出现
        }
        finally
        {
            try { File.Delete(temp); } catch { /* 尽力删临时文件 */ }
        }

        // ② oem edl
        log.AppendLine("$ fastboot " + edlCommand);
        ProcessResult edl = await fastboot.RawAsync(args, TimeSpan.FromSeconds(30));
        log.AppendLine(edl.Text.Trim());

        // ③ 9008 是否出现（唯一有效判据）
        bool appeared = await WaitFor9008Async(TimeSpan.FromSeconds(60), log).ConfigureAwait(false);
        log.AppendLine(appeared ? "9008 口已出现（设备进入 EDL）" : "等待 9008 口超时（60s 内未见 VID_05C6 且未见新 COM 口）");
        return (appeared, log.ToString());
    }

    /// <summary>已解锁路径：直接 oem edl → 等 9008。</summary>
    public static async Task<(bool Ok, string Log)> JumpUnlockedAsync(string edlCommand = "oem edl")
    {
        var fastboot = new Fastboot();
        var log = new StringBuilder();

        log.AppendLine("$ fastboot " + edlCommand);
        var args = edlCommand.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        ProcessResult edl = await fastboot.RawAsync(args, TimeSpan.FromSeconds(30));
        log.AppendLine(edl.Text.Trim());

        bool appeared = await WaitFor9008Async(TimeSpan.FromSeconds(60), log).ConfigureAwait(false);
        log.AppendLine(appeared ? "9008 口已出现（设备进入 EDL）" : "等待 9008 口超时（60s 内未见 VID_05C6 且未见新 COM 口）");
        return (appeared, log.ToString());
    }

    /// <summary>等 9008 出现：先记快照（COM 列表 + VID_05C6 计数），poll 直到有变化。</summary>
    private static async Task<bool> WaitFor9008Async(TimeSpan timeout, StringBuilder log)
    {
        string[] before = SerialPort.GetPortNames().OrderBy(p => p, StringComparer.OrdinalIgnoreCase).ToArray();
        int vidBefore = await CountVid05c6Async().ConfigureAwait(false);
        log.AppendLine($"快照：COM {before.Length} 个（{string.Join(", ", before)}）· VID_05C6 ×{vidBefore}");

        var deadline = DateTime.UtcNow + timeout;
        while (DateTime.UtcNow < deadline)
        {
            await Task.Delay(700).ConfigureAwait(false);
            string[] now = SerialPort.GetPortNames().OrderBy(p => p, StringComparer.OrdinalIgnoreCase).ToArray();
            int vidNow = await CountVid05c6Async().ConfigureAwait(false);
            if (vidNow > vidBefore)
            {
                log.AppendLine($"VID_05C6 数量 {vidBefore} → {vidNow}（9008 枚举成功）");
                return true;
            }
            string[] appeared = now.Except(before).ToArray();
            if (appeared.Length > 0)
            {
                log.AppendLine($"新 COM 口出现：{string.Join(", ", appeared)}");
                return true;
            }
        }
        return false;
    }

    private static async Task<int> CountVid05c6Async()
    {
        // 用 PowerShell 数 VID_05C6 设备数；失败返回 0（不判死 —— 由 COM 列表兜底）
        try
        {
            var psi = new System.Diagnostics.ProcessStartInfo
            {
                FileName = "powershell.exe",
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true,
            };
            psi.ArgumentList.Add("-NoProfile");
            psi.ArgumentList.Add("-Command");
            psi.ArgumentList.Add("(Get-PnpDevice -PresentOnly | Where-Object { $_.InstanceId -match 'VID_05C6' } | Measure-Object).Count");

            using var p = System.Diagnostics.Process.Start(psi)!;
            string? output = await p.StandardOutput.ReadToEndAsync().ConfigureAwait(false);
            p.WaitForExit(8000);
            if (int.TryParse(output?.Trim(), out int n)) return n;
            return 0;
        }
        catch { return 0; }
    }
}
