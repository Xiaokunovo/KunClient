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

    private static readonly Lazy<string> RootLazy = new(ResolveRoot, isThreadSafe: true);

    /// <summary>状态目录（优先 %LOCALAPPDATA%\KunClientState，不可写时回退到用户可写位置）。</summary>
    public static string Root() => RootLazy.Value;

    private static string ResolveRoot()
    {
        string local = Path.Combine(LocalAppData, DirName);
        string[] candidates =
        {
            local,
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), DirName),
            Path.Combine(AppContext.BaseDirectory, "data", DirName),
            Path.Combine(Path.GetTempPath(), DirName),
        };

        foreach (string dir in candidates)
        {
            try
            {
                Directory.CreateDirectory(dir);
                string probe = Path.Combine(dir, ".write-probe");
                File.WriteAllText(probe, "1");
                File.Delete(probe);

                // 回退时把旧目录里的登录态/订阅缓存/历史迁移过来（只复制，不删除）
                if (!string.Equals(dir, local, StringComparison.OrdinalIgnoreCase))
                {
                    try
                    {
                        if (Directory.Exists(local))
                        {
                            foreach (string file in Directory.GetFiles(local))
                            {
                                string target = Path.Combine(dir, Path.GetFileName(file));
                                if (!File.Exists(target)) File.Copy(file, target);
                            }
                        }
                    }
                    catch { }
                }
                return dir;
            }
            catch { }
        }

        try { Directory.CreateDirectory(local); } catch { }
        return local;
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
