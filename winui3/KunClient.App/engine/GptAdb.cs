// ─────────────────────────────────────────────────────────────────────────────
//  GptAdb — adb + 磁盘头 GPT 读写（对齐 Qt AdbGptReader）
//    · detectDisk：ls -l /dev/block/by-name/ → 按目标设备投票判整盘；失败退到 /proc/partitions
//    · readHead：dd bs=512 count=48 → root / chmod → adb pull → 嗅出扇区大小（512/4096）
//    · parse：纯 C# GPT 解析（EFI PART 头 + 128 个分区项；支持 512/4096 扇区）
//    · writeHead：push 备份到 /data/local/tmp → dd 写回 + conv=fsync（恢复 GPT）
//    · pullPartition：dd 分区 → pull 到本地（root 必需）
// ─────────────────────────────────────────────────────────────────────────────
using System;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Collections.Generic;

namespace KunClient.WinUI.Engine;

internal sealed class GptAdb
{
    private readonly Adb _adb;
    private readonly Action<string> _log;

    public GptAdb(Adb adb, Action<string> log)
    {
        _adb = adb;
        _log = log;
    }

    // ═══════════ root / 设备 ═══════════

    public async Task<bool> EnsureRootAsync()
    {
        // 部分 userdebug 机器 `adb root` 后 adbd 直接变 root；其余走 su
        ProcessResult r = await _adb.RawAsync(new[] { "root" }, TimeSpan.FromSeconds(10));
        _log("[GPT] adb root: " + r.Text.Trim());

        r = await _adb.RawAsync(new[] { "shell", "su", "-c", "id" }, TimeSpan.FromSeconds(15));
        if (r.Ok && r.Stdout.Contains("uid=0", StringComparison.Ordinal)) { _log("[GPT] 已连通 su root"); return true; }

        _log("[GPT] 无法获取 root（设备不是 userdebug/已装 su 但不可用）：" + r.Text.Trim());
        return false;
    }

    public async Task<AdbDevice> CurrentDeviceAsync()
    {
        var devices = await _adb.ListDevicesAsync();
        if (devices.Count == 0) throw new InvalidOperationException("未检测到 adb 设备");
        return devices[0];
    }

    // ═══════════ 磁盘节点探测 ═══════════

    public async Task<(string Disk, string Detail)?> DetectDiskAsync()
    {
        ProcessResult ls = await _adb.RawAsync(new[] { "shell", "ls", "-l", "/dev/block/by-name/" },
            TimeSpan.FromSeconds(20));
        var votes = new Dictionary<string, int>(StringComparer.Ordinal);

        foreach (string raw in ls.Stdout.Split('\n'))
        {
            string line = raw.Trim();
            if (line.Length == 0 || !line.Contains("->", StringComparison.Ordinal)) continue;

            // 形如: lrwxrwxrwx ... boot -> /dev/block/sda34 或 -> mmcblk0p12
            int idx = line.LastIndexOf('>');  // 箭头是 "-> "
            if (idx < 0) continue;
            string target = line[(idx + 1)..].Trim();
            string diskCandidate = StripPartitionSuffix(NormalizeBlockPath(target));
            if (diskCandidate.Length == 0) continue;
            votes.TryGetValue(diskCandidate, out int v);
            votes[diskCandidate] = v + 1;
        }

        string? disk = null;
        if (votes.Count > 0)
            disk = votes.OrderByDescending(kv => kv.Value).ThenBy(kv => kv.Key.Length).First().Key;

        if (disk is null)
        {
            ProcessResult cat = await _adb.RawAsync(new[] { "shell", "cat", "/proc/partitions" },
                TimeSpan.FromSeconds(10));
            var lines = new List<(string Name, long Blocks)>();
            foreach (string raw in cat.Stdout.Split('\n'))
            {
                string[] p = raw.Split(new[] { ' ', '\t' }, StringSplitOptions.RemoveEmptyEntries);
                if (p.Length >= 4 && long.TryParse(p[2], out long blocks))
                    lines.Add((p[3], blocks));
            }
            // 最大整块盘（不带 p 后缀的 mmcblk0 / sda）
            var whole = lines.Where(l => !l.Name.Contains('p') || l.Name.EndsWith("mmcblk0", StringComparison.Ordinal))
                             .OrderByDescending(l => l.Blocks).FirstOrDefault();
            if (whole.Name is not null) disk = "/dev/block/" + whole.Name;
        }

        if (disk is null)
            return (null, "ls /dev/block/by-name/ 与 /proc/partitions 都没识别出整盘");

        string detail = $"by-name 投票 {votes.Count} 个候选；{votes.Count} 盘节点映射到的候选：" +
            string.Join("; ", votes.Select(kv => $"{kv.Key}={kv.Value}"));
        _log($"[GPT] 整盘节点: {disk}（{detail}）");
        return (disk, detail);
    }

    private static string NormalizeBlockPath(string target)
    {
        if (target.StartsWith('/')) return target;
        // by-name 的相对目标：常见 "../sda34" 或 "sda34"
        if (target.StartsWith("..", StringComparison.Ordinal))
            return "/dev/block/" + target.Split('/').Last();
        return "/dev/block/" + target;
    }

    private static string StripPartitionSuffix(string path)
    {
        int slash = path.LastIndexOf('/');
        if (slash < 0) return "";
        string name = path[(slash + 1)..];
        if (name.StartsWith("mmcblk", StringComparison.OrdinalIgnoreCase))
        {
            int pn = name.LastIndexOf('p');
            if (pn > 0 && char.IsDigit(name[^1])) return path[..(slash + 1 + pn)];
            return path;
        }
        while (name.Length > 0 && char.IsDigit(name[^1])) name = name[..^1];
        if (name.Length == 0) return "";
        return path[..(slash + 1)] + name;
    }

    // ═══════════ 磁盘头读取（备份 GPT）═══════════

    /// <summary>dd bs=512 count=48，返回原始 24576 字节头。</summary>
    public async Task<byte[]?> ReadHeadAsync(string? disk)
    {
        if (!await EnsureRootAsync()) return null;

        disk ??= (await DetectDiskAsync())?.Disk;
        if (string.IsNullOrEmpty(disk)) return null;

        string remote = "/data/local/tmp/kun_gpt_head.bin";
        string local = System.IO.Path.Combine(Path.GetTempPath(), "kun_gpt_head.bin");

        ProcessResult dd = await _adb.RawAsync(new[]
        {
            "shell", "su", "-c", $"dd if={disk} of={remote} bs=512 count=48 && chmod 644 {remote}"
        }, TimeSpan.FromMinutes(2));
        if (!dd.Ok) { _log("[GPT] dd 失败: " + dd.Text.Trim()); return null; }

        ProcessResult pull = await _adb.RawAsync(new[] { "pull", remote, local }, TimeSpan.FromMinutes(2));
        await _adb.RawAsync(new[] { "shell", "rm", "-f", remote }, TimeSpan.FromSeconds(10));
        if (!pull.Ok || !File.Exists(local))
        {
            _log("[GPT] pull 失败: " + pull.Text.Trim());
            return null;
        }

        byte[] head = await File.ReadAllBytesAsync(local);
        if (head.Length < 24576) { _log($"[GPT] 头太小：{head.Length} 字节"); return null; }
        _log($"[GPT] 磁盘头已读取：{head.Length} 字节（来自 {disk}）");
        return head;
    }

    // ═══════════ 分区直取（dd → pull）═══════════

    public async Task<bool> PullPartitionAsync(string disk, GptEntryInfo entry, string localPath, int sectorSize)
    {
        if (!await EnsureRootAsync()) return false;

        string remote = "/data/local/tmp/kun_part.img";
        ulong lbaCount = entry.LastLba - entry.FirstLba + 1;

        ProcessResult dd = await _adb.RawAsync(new[]
        {
            "shell", "su", "-c",
            $"dd if={disk} of={remote} bs={sectorSize} skip={entry.FirstLba} count={lbaCount}"
        }, TimeSpan.FromHours(1));
        if (!dd.Ok) { _log("[GPT] 分区 dd 失败: " + dd.Text.Trim()); return false; }

        ProcessResult pull = await _adb.RawAsync(new[] { "pull", remote, localPath }, TimeSpan.FromMinutes(20));
        await _adb.RawAsync(new[] { "shell", "rm", "-f", remote }, TimeSpan.FromSeconds(10));
        if (!pull.Ok || !File.Exists(localPath))
        {
            _log("[GPT] 分区 pull 失败: " + pull.Text.Trim());
            return false;
        }
        _log($"[GPT] 分区导出完成：{localPath}");
        return true;
    }

    // ═══════════ 写 GPT（恢复）═══════════

    public async Task<bool> WriteHeadAsync(string disk, byte[] data, int sectorSize)
    {
        if (!await EnsureRootAsync()) return false;
        if (data.Length == 0 || data.Length % sectorSize != 0)
        {
            _log($"[GPT] 写回数据必须是扇区大小的整数倍（{data.Length} 字节，扇区 {sectorSize}）");
            return false;
        }

        string local = System.IO.Path.Combine(Path.GetTempPath(), "kun_gpt_restore.bin");
        string remote = "/data/local/tmp/kun_gpt_restore.bin";
        await File.WriteAllBytesAsync(local, data);

        ProcessResult push = await _adb.RawAsync(new[] { "push", local, remote }, TimeSpan.FromMinutes(2));
        if (!push.Ok) { _log("[GPT] push 失败: " + push.Text.Trim()); return false; }

        int sectors = data.Length / sectorSize;
        ProcessResult dd = await _adb.RawAsync(new[]
        {
            "shell", "su", "-c", $"dd if={remote} of={disk} bs={sectorSize} count={sectors} conv=fsync"
        }, TimeSpan.FromMinutes(2));
        await _adb.RawAsync(new[] { "shell", "sync" }, TimeSpan.FromSeconds(10));
        await _adb.RawAsync(new[] { "shell", "rm", "-f", remote }, TimeSpan.FromSeconds(10));
        if (!dd.Ok) { _log("[GPT] 写回失败: " + dd.Text.Trim()); return false; }
        _log("[GPT] 磁盘头已写回（GPT 已恢复）");
        return true;
    }
}
