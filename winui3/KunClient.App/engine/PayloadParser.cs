// ─────────────────────────────────────────────────────────────────────────────
//  PayloadParser — C# 移植（对齐 Qt PayloadParser.{h,cpp} / storage 目录）
//    Android OTA `payload.bin`（CrAU）解析与分区提取
//    文件布局：[24 字节头][manifest(protobuf)][metadata 签名][操作数据区]
//      头：CrAU(4) / version u64 大端 / manifest_size u64 大端 / sig_size u32 大端
//      数据区起点 = 24 + manifest_size + sig_size
//    manifest（只解我们需要的字段，手写 protobuf 解析）：
//      DeltaArchiveManifest.partitions = 13
//      PartitionUpdate.partition_name = 1 / new_partition_info = 7 / operations = 8
//      InstallOperation.type = 1 / data_offset = 2 / data_length = 3 / dst_extents = 6
//      Extent.start_block = 1 / num_blocks = 2
//    支持 REPLACE(0) / REPLACE_BZ(1) / REPLACE_XZ(8) / REPLACE_ZSTD(14) /
//                   ZERO(6) / DISCARD(7)
//    增量包（SOURCE_COPY/BSDIFF/PUFFDIFF/...）报「需要完整 OTA」
//    bz2/xz/zstd 解压走系统自带 bsdtar（Windows 10+ 自带，支持 lzma/bz2/zstd）
// ─────────────────────────────────────────────────────────────────────────────
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace KunClient.WinUI.Engine;

public sealed record PayloadPartitionInfo(string Name, ulong Size, ulong DataBytes,
    int OperationCount);

public sealed record PayloadInfo(ulong FileSize, ulong ManifestSize, ulong DataOffset,
    IReadOnlyList<PayloadPartitionInfo> Partitions);

public static class PayloadParser
{
    public const ulong BlockSize = 4096;
    private const ulong MaxManifestSize = 64UL * 1024 * 1024;
    private const ulong MaxOperationBytes = 512UL * 1024 * 1024;

    public static bool IsCrAu(string path)
    {
        try
        {
            using var fs = File.OpenRead(path);
            Span<byte> head = stackalloc byte[4];
            if (fs.Read(head) != 4) return false;
            return head[0] == (byte)'C' && head[1] == (byte)'r' && head[2] == (byte)'A' && head[3] == (byte)'U';
        }
        catch { return false; }
    }

    // ══════════════════ 极小 protobuf 读取器 ══════════════════
    private sealed class ProtoReader
    {
        private readonly byte[] _data;
        private int _pos;

        public ProtoReader(byte[] data) { _data = data; }
        public bool AtEnd => _pos >= _data.Length;

        public bool ReadVarint(out ulong value)
        {
            value = 0;
            int shift = 0;
            while (_pos < _data.Length && shift <= 63)
            {
                byte b = _data[_pos++];
                value |= (ulong)(b & 0x7F) << shift;
                if ((b & 0x80) == 0) return true;
                shift += 7;
            }
            return false;
        }

        public bool ReadTag(out int field, out int wire)
        {
            field = wire = 0;
            if (!ReadVarint(out ulong tag)) return false;
            field = (int)(tag >> 3);
            wire = (int)(tag & 0x7);
            return true;
        }

        public bool ReadLengthDelimited(out byte[]? slice)
        {
            slice = null;
            if (!ReadVarint(out ulong length)) return false;
            if (length > (ulong)(_data.Length - _pos)) return false;
            slice = new byte[(int)length];
            Array.Copy(_data, _pos, slice, 0, (int)length);
            _pos += (int)length;
            return true;
        }

        public bool Skip(int wire) => wire switch
        {
            0 => ReadVarint(out _),
            1 => SkipBytes(8),
            2 => ReadLengthDelimited(out _),
            5 => SkipBytes(4),
            _ => false,
        };

        private bool SkipBytes(int n)
        {
            if (_pos + n > _data.Length) return false;
            _pos += n;
            return true;
        }
    }

    // ══════════════════ manifest 结构 ══════════════════
    private sealed class ParsedOp
    {
        public int Type = -1;
        public ulong DataOffset;
        public ulong DataLength;
        public List<(ulong Start, ulong Count)> Extents = new();
    }

    private sealed class ParsedPartition
    {
        public string Name = "";
        public ulong Size;
        public List<ParsedOp> Ops = new();
    }

    private static bool ParseExtent(byte[] data, out (ulong Start, ulong Count) extent)
    {
        extent = default;
        ulong start = 0, count = 0;
        var reader = new ProtoReader(data);
        while (!reader.AtEnd)
        {
            if (!reader.ReadTag(out int field, out int wire)) return false;
            if (wire == 0 && field == 1) { if (!reader.ReadVarint(out start)) return false; }
            else if (wire == 0 && field == 2) { if (!reader.ReadVarint(out count)) return false; }
            else if (!reader.Skip(wire)) return false;
        }
        extent = (start, count);
        return true;
    }

    private static bool ParseOperation(byte[] data, out ParsedOp op)
    {
        op = new ParsedOp();
        var reader = new ProtoReader(data);
        while (!reader.AtEnd)
        {
            if (!reader.ReadTag(out int field, out int wire)) return false;
            if (wire == 0 && field == 1)
            {
                if (!reader.ReadVarint(out ulong t)) return false;
                op.Type = (int)t;
            }
            else if (wire == 0 && field == 2)
            {
                if (!reader.ReadVarint(out op.DataOffset)) return false;
            }
            else if (wire == 0 && field == 3)
            {
                if (!reader.ReadVarint(out op.DataLength)) return false;
            }
            else if (wire == 2 && field == 6)
            {
                if (!reader.ReadLengthDelimited(out byte[]? slice) || slice is null) return false;
                if (!ParseExtent(slice, out var extent)) return false;
                op.Extents.Add(extent);
            }
            else if (!reader.Skip(wire)) return false;
        }
        return true;
    }

    private static bool ParsePartitionInfoSize(byte[] data, out ulong partitionSize)
    {
        partitionSize = 0;
        var reader = new ProtoReader(data);
        while (!reader.AtEnd)
        {
            if (!reader.ReadTag(out int field, out int wire)) return false;
            if (wire == 0 && field == 1) { if (!reader.ReadVarint(out partitionSize)) return false; }
            else if (!reader.Skip(wire)) return false;
        }
        return true;
    }

    private static bool ParsePartition(byte[] data, out ParsedPartition partition, out string? error)
    {
        partition = new ParsedPartition();
        error = null;
        var reader = new ProtoReader(data);
        while (!reader.AtEnd)
        {
            if (!reader.ReadTag(out int field, out int wire))
            {
                error = "payload manifest 里的分区结构损坏";
                return false;
            }
            if (wire == 2 && field == 1)
            {
                if (!reader.ReadLengthDelimited(out byte[]? nameBytes) || nameBytes is null) return false;
                partition.Name = Encoding.UTF8.GetString(nameBytes);
            }
            else if (wire == 2 && field == 7)
            {
                if (!reader.ReadLengthDelimited(out byte[]? info) || info is null) return false;
                ParsePartitionInfoSize(info, out partition.Size);
            }
            else if (wire == 2 && field == 8)
            {
                if (!reader.ReadLengthDelimited(out byte[]? opBytes) || opBytes is null) return false;
                if (!ParseOperation(opBytes, out ParsedOp op))
                {
                    error = "payload manifest 里的操作结构损坏";
                    return false;
                }
                partition.Ops.Add(op);
            }
            else if (!reader.Skip(wire))
            {
                error = "payload manifest 字段无法解析（wire 类型异常）";
                return false;
            }
        }
        return true;
    }

    private static bool ParseManifest(byte[] manifest, out List<ParsedPartition> partitions, out string? error)
    {
        partitions = new List<ParsedPartition>();
        error = null;
        var reader = new ProtoReader(manifest);
        while (!reader.AtEnd)
        {
            if (!reader.ReadTag(out int field, out int wire))
            {
                error = "payload manifest 头部损坏";
                return false;
            }
            if (wire == 2 && field == 13)
            {
                if (!reader.ReadLengthDelimited(out byte[]? slice) || slice is null) return false;
                if (!ParsePartition(slice, out ParsedPartition partition, out error)) return false;
                if (partition.Name.Length > 0) partitions.Add(partition);
            }
            else if (!reader.Skip(wire))
            {
                error = "payload manifest 字段无法解析（wire 类型异常）";
                return false;
            }
        }
        return true;
    }

    private static bool ReadHeaderAndManifest(FileStream file, out byte[] manifest, out ulong dataOffset, out string? error)
    {
        manifest = Array.Empty<byte>();
        dataOffset = 0;
        error = null;

        byte[] header = new byte[24];
        file.Seek(0, SeekOrigin.Begin);
        int read = 0;
        while (read < 24)
        {
            int n = file.Read(header, read, 24 - read);
            if (n <= 0) break;
            read += n;
        }
        if (read < 24 || file.Length < 24)
        {
            error = "文件太小，不是有效的 payload.bin";
            return false;
        }

        if (header[0] != 'C' || header[1] != 'r' || header[2] != 'A' || header[3] != 'U')
        {
            error = "不是 CrAU 格式的 payload.bin";
            return false;
        }

        ulong version = ReadBigEndianU64(header, 4);
        ulong manifestSize = ReadBigEndianU64(header, 12);
        ulong sigSize = version >= 2 ? ReadBigEndianU32(header, 20) : 0;

        if (version != 1 && version != 2)
        {
            error = $"不支持的 payload 版本: {version}";
            return false;
        }
        if (manifestSize == 0 || manifestSize > MaxManifestSize || 24 + manifestSize > (ulong)file.Length)
        {
            error = $"payload manifest 长度异常: {manifestSize}";
            return false;
        }

        file.Seek(24, SeekOrigin.Begin);
        manifest = new byte[(int)manifestSize];
        int got = 0;
        while (got < manifest.Length)
        {
            int n = file.Read(manifest, got, manifest.Length - got);
            if (n <= 0) break;
            got += n;
        }
        if ((ulong)got != manifestSize)
        {
            error = "payload manifest 读取不完整";
            return false;
        }
        dataOffset = 24 + manifestSize + sigSize;
        return true;
    }

    private static ulong ReadBigEndianU64(byte[] buf, int offset)
    {
        ulong v = 0;
        for (int i = 0; i < 8; i++) v = (v << 8) | buf[offset + i];
        return v;
    }

    private static uint ReadBigEndianU32(byte[] buf, int offset)
    {
        uint v = 0;
        for (int i = 0; i < 4; i++) v = (v << 8) | buf[offset + i];
        return v;
    }

    public static string OperationTypeName(int type) => type switch
    {
        0 => "REPLACE",
        1 => "REPLACE_BZ",
        2 => "MOVE",
        3 => "BSDIFF",
        4 => "SOURCE_COPY",
        5 => "SOURCE_BSDIFF",
        6 => "ZERO",
        7 => "DISCARD",
        8 => "REPLACE_XZ",
        9 => "PUFFDIFF",
        10 => "BROTLI_BSDIFF",
        11 => "ZUCCHINI",
        12 => "LZ4DIFF_BSDIFF",
        13 => "LZ4DIFF_PUFFDIFF",
        14 => "REPLACE_ZSTD",
        _ => $"未知({type})",
    };

    /// <summary>只看 manifest，列出分区（不提取）。返回 false 时 error 有原因。</summary>
    public static bool Inspect(string path, out PayloadInfo? info, out string? error)
    {
        info = null;
        error = null;

        try
        {
            using FileStream file = File.OpenRead(path);
            if (!ReadHeaderAndManifest(file, out byte[] manifest, out ulong dataOffset, out error))
                return false;
            if (!ParseManifest(manifest, out List<ParsedPartition> partitions, out error))
                return false;
            if (partitions.Count == 0)
            {
                error = "payload manifest 里没有任何分区";
                return false;
            }

            var entries = new List<PayloadPartitionInfo>(partitions.Count);
            foreach (ParsedPartition p in partitions)
            {
                ulong extentTotal = 0;
                ulong dataBytes = 0;
                foreach (ParsedOp op in p.Ops)
                {
                    dataBytes += op.DataLength;
                    if (op.Extents.Count == 0) continue;
                    var last = op.Extents[^1];
                    ulong end = (last.Start + last.Count) * BlockSize;
                    if (end > extentTotal) extentTotal = end;
                }
                ulong size = p.Size > 0 ? p.Size : extentTotal;
                entries.Add(new PayloadPartitionInfo(p.Name, size, dataBytes, p.Ops.Count));
            }

            info = new PayloadInfo((ulong)file.Length, (ulong)manifest.Length, dataOffset, entries);
            return true;
        }
        catch (Exception ex)
        {
            error = $"无法打开 payload: {ex.Message}";
            return false;
        }
    }

    // ══════════════════ bsdtar 解压（bz2/xz/zstd 共用）══════════════════
    private static readonly object LzmaLock = new();

    /// <summary>把整个压缩段交给 Windows 自带的 bsdtar（tar.exe）：写入临时输入文件，xOf 读回解压结果。</summary>
    private static bool Decompress(byte[] input, string extension, out byte[] output, out string? error)
    {
        output = Array.Empty<byte>();
        error = null;
        if (input.Length == 0) { error = "压缩段为空"; return false; }

        string tmpDir = Path.Combine(Path.GetTempPath(), "KunClient-payload");
        Directory.CreateDirectory(tmpDir);
        string tmpInput = Path.Combine(tmpDir, Guid.NewGuid().ToString("N") + extension);

        try
        {
            File.WriteAllBytes(tmpInput, input);

            using var proc = new System.Diagnostics.Process();
            proc.StartInfo = new System.Diagnostics.ProcessStartInfo("tar.exe")
            {
                Arguments = $"-xOf \"{tmpInput}\"",
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true,
            };
            proc.Start();
            using var ms = new MemoryStream();
            proc.StandardOutput.BaseStream.CopyTo(ms);
            proc.WaitForExit(60_000);

            if (proc.ExitCode != 0)
            {
                string stderr = proc.StandardError.ReadToEnd().Trim();
                error = $"bsdtar 解压失败（如未装 bzip2/xz/zstd 支持）：{stderr}";
                return false;
            }
            output = ms.ToArray();
            return true;
        }
        catch (Exception ex)
        {
            error = "解压失败：" + ex.Message;
            return false;
        }
        finally
        {
            try { File.Delete(tmpInput); } catch { /* 尽力清理 */ }
        }
    }

    private static ulong ExtentsBytes(List<(ulong Start, ulong Count)> extents)
    {
        ulong total = 0;
        foreach (var e in extents) total += e.Count * BlockSize;
        return total;
    }

    private static bool WriteAcrossExtents(FileStream output, List<(ulong Start, ulong Count)> extents,
        byte[] data, string partition, out string? error)
    {
        error = null;
        int offset = 0;
        foreach (var (start, count) in extents)
        {
            long bytes = (long)(count * BlockSize);
            if ((long)data.Length - offset < bytes)
            {
                error = $"{partition}: 解出的数据比目标区间短（{data.Length} < {(long)offset + bytes}）";
                return false;
            }
            output.Seek((long)(start * BlockSize), SeekOrigin.Begin);
            output.Write(data, offset, (int)bytes);
            offset += (int)bytes;
        }
        return true;
    }

    /// <summary>提取分区 outputDirectory/&lt;分区名&gt;.img。partitions 空 = 全部。</summary>
    public static bool Extract(string path, string outputDirectory,
        IReadOnlyList<string>? requestedPartitions, out List<string> extracted,
        out string? error, IProgress<(int Percent, string Message)>? progress = null,
        Func<bool>? cancel = null)
    {
        extracted = new List<string>();
        error = null;

        if (string.IsNullOrWhiteSpace(outputDirectory))
        {
            error = "未指定输出目录";
            return false;
        }
        Directory.CreateDirectory(outputDirectory);

        try
        {
            using FileStream file = File.OpenRead(path);
            if (!ReadHeaderAndManifest(file, out byte[] manifest, out ulong dataOffset, out error))
                return false;
            if (!ParseManifest(manifest, out List<ParsedPartition> all, out error))
                return false;

            // 先校验请求的分区都在（报错指名道姓）
            if (requestedPartitions is not null && requestedPartitions.Count > 0)
            {
                foreach (string requested in requestedPartitions)
                {
                    if (!all.Any(p => p.Name == requested))
                    {
                        error = $"payload 里没有分区 {requested}";
                        return false;
                    }
                }
            }

            List<ParsedPartition> targets = requestedPartitions is { Count: > 0 }
                ? all.Where(p => requestedPartitions.Contains(p.Name)).ToList()
                : all;
            if (targets.Count == 0)
            {
                error = "没有匹配的分区可提取";
                return false;
            }

            int totalOps = targets.Sum(p => p.Ops.Count);
            int doneOps = 0;

            foreach (ParsedPartition partition in targets)
            {
                string outputPath = Path.Combine(outputDirectory, partition.Name + ".img");
                using FileStream output = File.Create(outputPath);

                ulong partitionSize = partition.Size;
                if (partitionSize == 0)
                {
                    foreach (ParsedOp op in partition.Ops)
                        foreach (var e in op.Extents)
                            partitionSize = Math.Max(partitionSize, (e.Start + e.Count) * BlockSize);
                }
                if (partitionSize > 0) output.SetLength((long)partitionSize);

                foreach (ParsedOp op in partition.Ops)
                {
                    if (cancel is not null && cancel())
                    {
                        error = "已取消";
                        return false;
                    }

                    ulong targetBytes = ExtentsBytes(op.Extents);
                    string label = $"{partition.Name} ({OperationTypeName(op.Type)})";

                    switch (op.Type)
                    {
                        case 6: // ZERO
                            foreach (var (start, count) in op.Extents)
                            {
                                output.Seek((long)(start * BlockSize), SeekOrigin.Begin);
                                ulong remaining = count * BlockSize;
                                byte[] zeros = new byte[1 << 20];
                                while (remaining > 0)
                                {
                                    int chunk = (int)Math.Min(remaining, (ulong)zeros.Length);
                                    output.Write(zeros, 0, chunk);
                                    remaining -= (ulong)chunk;
                                }
                            }
                            break;
                        case 7: // DISCARD — 留洞即可
                            break;
                        case 0: // REPLACE — 原始拷贝
                            if (op.DataLength < targetBytes)
                            {
                                error = $"{partition.Name}: 数据长度不足 {op.DataLength} < {targetBytes}";
                                return false;
                            }
                            {
                                byte[] data = new byte[(int)targetBytes];
                                file.Seek((long)(dataOffset + op.DataOffset), SeekOrigin.Begin);
                                file.ReadExactly(data);
                                if (!WriteAcrossExtents(output, op.Extents, data, partition.Name, out error))
                                    return false;
                            }
                            break;
                        case 1:  // REPLACE_BZ
                        case 8:  // REPLACE_XZ
                        case 14: // REPLACE_ZSTD
                        {
                            if (op.DataLength == 0 || op.DataLength > MaxOperationBytes)
                            {
                                error = $"{partition.Name}: 压缩段长度异常 {op.DataLength}";
                                return false;
                            }
                            file.Seek((long)(dataOffset + op.DataOffset), SeekOrigin.Begin);
                            byte[] compressed = new byte[(int)op.DataLength];
                            file.ReadExactly(compressed);

                            string ext = op.Type == 1 ? ".bz2" : op.Type == 8 ? ".xz" : ".zst";
                            if (!Decompress(compressed, ext, out byte[] data, out string? dz))
                            {
                                error = $"{partition.Name}: {dz}";
                                return false;
                            }
                            if (!WriteAcrossExtents(output, op.Extents, data, partition.Name, out error))
                                return false;
                            break;
                        }
                        default:
                            error = $"{partition.Name}: 该分区是增量包操作 {OperationTypeName(op.Type)}，" +
                                    "需要旧镜像参与，暂不支持。请使用完整 OTA（full payload）。";
                            return false;
                    }

                    doneOps++;
                    progress?.Report((totalOps > 0 ? doneOps * 100 / totalOps : 100, $"已写入 {label}"));
                }

                output.Flush();
                extracted.Add(partition.Name + ".img");
            }

            progress?.Report((100, "全部完成"));
            return true;
        }
        catch (Exception ex)
        {
            error = "payload 解析/提取失败：" + ex.Message;
            return false;
        }
    }
}
