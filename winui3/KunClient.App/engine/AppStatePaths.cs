// ─────────────────────────────────────────────────────────────────────────────
//  AppStatePaths —— %LOCALAPPDATA%\KunClientState（长期状态目录）
//  对齐 Qt 侧 kc/config/AppStatePaths.{h,cpp}：只做 WinUI 3 需要的部分。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;

namespace KunClient.WinUI.Engine;

internal static class AppStatePaths
{
    private const string DirName = "KunClientState";
    private const string LegacyDirName = "KunClient";        // 退出清理会被整个删掉，仅迁移读
    private const string LegacyDirName2 = "KunFlashTool";    // 更早历史目录名，仅迁移读

    private static string LocalAppData =>
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);

    /// <summary>%LOCALAPPDATA%\KunClientState（返回前确保已存在；失败静默同 Qt）。</summary>
    public static string Root()
    {
        string dir = Path.Combine(LocalAppData, DirName);
        try { Directory.CreateDirectory(dir); } catch { /* 目录不可写时调用方自行容错 */ }
        return dir;
    }

    public static string Combine(string fileName) => Path.Combine(Root(), fileName);

    public static string Legacy(string fileName) =>
        Path.Combine(LocalAppData, LegacyDirName, fileName);

    public static string Legacy2(string fileName) =>
        Path.Combine(LocalAppData, LegacyDirName2, fileName);

    /// <summary>原子写（QSaveFile 的等价物）：临时文件 + 覆盖式 Move。</summary>
    public static bool WriteAtomic(string path, byte[] content)
    {
        try
        {
            string? dir = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            string tmp = Path.Combine(dir!, Path.GetFileName(path) + ".tmp");
            File.WriteAllBytes(tmp, content);
            File.Move(tmp, path, overwrite: true);
            return true;
        }
        catch { return false; }
    }

    /// <summary>读全部字节；不存在 / 空文件返回 null。</summary>
    public static byte[]? ReadAll(string path)
    {
        try
        {
            if (!File.Exists(path)) return null;
            byte[] data = File.ReadAllBytes(path);
            return data.Length == 0 ? null : data;
        }
        catch { return null; }
    }
}
