// ─────────────────────────────────────────────────────────────────────────────
//  ChecksumService —— 固件校验（MD5 / SHA-256，对齐 Qt kc::tools::FirmwareChecksum）
//    · 摘要流式计算（1 MiB 一块，大文件不爆内存）
//    · 核心格式 coreutils md5sum/sha256sum：`<小写hex>␣␣<文件名>`
//    · 校验/生成 .md5 / .sha256 校验文件（写/读/比对）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;

namespace KunClient.WinUI.Engine;

internal static class ChecksumService
{
    internal enum HashAlgo { Md5, Sha256 }

    public static string AlgorithmName(HashAlgo algo) => algo == HashAlgo.Sha256 ? "sha256" : "md5";

    public static string FileSuffix(HashAlgo algo) => algo == HashAlgo.Sha256 ? ".sha256" : ".md5";

    public static bool IsChecksumFile(string path)
        => path.EndsWith(".md5", StringComparison.OrdinalIgnoreCase)
        || path.EndsWith(".sha256", StringComparison.OrdinalIgnoreCase)
        || Path.GetFileName(path).EndsWith(".md5sum", StringComparison.OrdinalIgnoreCase)
        || Path.GetFileName(path).EndsWith(".sha256sum", StringComparison.OrdinalIgnoreCase);

    /// <summary>逐文件算摘要（流式）。失败返回空串 + error。</summary>
    public static string HashFile(string path, HashAlgo algo, out string? error,
                                  Action<long, long>? progress = null)
    {
        error = null;
        try
        {
            long length = new FileInfo(path).Length;
            HashAlgorithm hasher = algo == HashAlgo.Sha256
                ? SHA256.Create()
                : MD5.Create();
            using var stream = File.OpenRead(path);
            byte[] buffer = new byte[1024 * 1024];
            long total = 0;
            int read;
            while ((read = stream.Read(buffer, 0, buffer.Length)) > 0)
            {
                hasher.TransformBlock(buffer, 0, read, null, 0);
                total += read;
                progress?.Invoke(total, length);
            }
            hasher.TransformFinalBlock(Array.Empty<byte>(), 0, 0);
            byte[] digest = hasher.Hash ?? Array.Empty<byte>();
            return Convert.ToHexStringLower(digest);
        }
        catch (Exception ex)
        {
            error = "读取失败：" + ex.Message;
            return string.Empty;
        }
    }

    /// <summary>格式化一行校验文本（coreutils：小写 hex + 两空格 + 文件名，含二进制 `\` 前缀规则不做）。</summary>
    public static string FormatLine(string hashHex, string fileName)
        => hashHex.ToLowerInvariant() + "  " + fileName;

    /// <summary>解析校验文件：返回 (hash, 文件名) 列表。损坏行（没有明显分隔）被跳过。</summary>
    public static List<(string Hash, string FileName)> ParseChecksumText(string text)
    {
        var result = new List<(string, string)>();
        foreach (string raw in text.Split('\n'))
        {
            string line = raw.TrimEnd('\r');
            if (line.Length < 34) continue;
            int sep = line.IndexOf("  ", StringComparison.Ordinal);
            if (sep < 0) sep = line.IndexOf(' ', StringComparison.Ordinal); // 兼容单空格
            if (sep <= 0) continue;
            string hash = line[..sep].Trim().ToLowerInvariant();
            string file = line[(sep + 1)..].Trim().TrimStart('*', ' ');
            if (hash.Length is not (32 or 64)) continue;
            if (hash.Any(c => !Uri.IsHexDigit(c))) continue;
            if (file.Length == 0) continue;
            result.Add((hash, file));
        }
        return result;
    }

    public static string BuildChecksumContent(IEnumerable<(string Hash, string FileName)> lines)
        => string.Join("\n", lines.Select(l => FormatLine(l.Hash, l.FileName))) + "\n";

    /// <summary>校验一个文件：.sha256/.md5 同目录存在则直接比对；否则返回 needsCheck=false。</summary>
    public static (ChecksumVerifyResult Result, string? Error) VerifyFile(string path, HashAlgo algo)
    {
        string file = Path.GetFileName(path);
        string checkFile = Path.ChangeExtension(path, FileSuffix(algo));
        bool explicitCheck = File.Exists(checkFile);

        string hashArg = HashFile(path, algo, out string? hashErr);
        if (hashArg.Length == 0) return (new ChecksumVerifyResult(false, false, "", checkFile), hashErr);

        if (!explicitCheck)
            return (new ChecksumVerifyResult(true, true, hashArg, checkFile), null);   // 没有校验文件：只算不比对

        string text = File.ReadAllText(checkFile);
        var entries = ParseChecksumText(text);
        (string Hash, string FileName)? match = entries.FirstOrDefault(e =>
            e.FileName.Equals(file, StringComparison.OrdinalIgnoreCase)
            || e.FileName.EndsWith("/" + file, StringComparison.OrdinalIgnoreCase));

        if (match is null && entries.Count == 1) match = entries[0];         // 单文件校验包

        bool ok = match is not null && match.Value.Hash == hashArg;
        return (new ChecksumVerifyResult(true, ok, hashArg, checkFile), null);
    }

    public readonly record struct ChecksumVerifyResult(
        bool Completed, bool Ok, string Hash, string ChecksumFile);
}
