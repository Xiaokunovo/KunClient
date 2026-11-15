// ─────────────────────────────────────────────────────────────────────────────
//  StoredFile —— KC1. 落盘格式（固定密钥 XOR + Base64）
//  对齐 Qt 侧 AuthSession.cpp / SubscriptionService.cpp 的 obfuscate/deobfuscate：
//    文件内容 = "KC1." + Base64(UTF8(json) XOR key) + \n
//  🔴 这不是加密，密钥就写在下面；作用是让「记事本打开看不到明文 token」。
//     与 Qt 双向兼容：任一版本读写的 login.dat / subscription.dat 对方都能读。
// ─────────────────────────────────────────────────────────────────────────────
using System.Text;

namespace KunClient.WinUI.Engine;

internal static class StoredFile
{
    private const string Magic = "KC1.";

    /// <summary>明文 JSON → 文件字节（含尾换行）。</summary>
    public static byte[] Encode(string json, string xorKey)
    {
        byte[] payload = Encoding.UTF8.GetBytes(json);
        byte[] key = Encoding.UTF8.GetBytes(xorKey);
        byte[] xored = new byte[payload.Length];
        for (int i = 0; i < payload.Length; i++)
            xored[i] = (byte)(payload[i] ^ key[i % key.Length]);
        return Encoding.ASCII.GetBytes(Magic + Convert.ToBase64String(xored) + "\n");
    }

    /// <summary>文件字节 → 明文 JSON；格式不对 / 解不出返回 null。</summary>
    public static string? Decode(byte[] fileBytes, string xorKey)
    {
        // Qt 侧读时 .trimmed() 去尾部空白；前缀锚定 "KC1."，不猜格式
        string raw = Encoding.ASCII.GetString(fileBytes).Trim();
        if (!raw.StartsWith(Magic, StringComparison.Ordinal)) return null;

        string b64 = raw.Substring(Magic.Length).Trim();
        byte[] xored;
        try { xored = Convert.FromBase64String(b64); }
        catch (FormatException) { return null; }

        byte[] key = Encoding.UTF8.GetBytes(xorKey);
        byte[] outBytes = new byte[xored.Length];
        for (int i = 0; i < xored.Length; i++)
            outBytes[i] = (byte)(xored[i] ^ key[i % key.Length]);
        return Encoding.UTF8.GetString(outBytes);
    }
}
