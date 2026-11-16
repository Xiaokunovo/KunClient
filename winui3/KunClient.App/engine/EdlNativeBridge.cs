// ─────────────────────────────────────────────────────────────────────────
//  EdlNativeBridge —— 原生（Qt-free / Win32）EDL 引擎桥
//
//  · 源码：E:\flashtool\native\edl（Sahara / Firehose / GptParser / DynamicSuper）
//  · 通过 P/Invoke 调用 KunEdlNative.dll（C ABI）
//  · 原生引擎功能：打开串口 → Sahara 唤醒/上传编程器 → Firehose Configure
//    → GPT 读取/解析 → 分区备份/写入/擦除/重启
//  · dll 缺失时 IsAvailable() == false，自动回退托管引擎
// ─────────────────────────────────────────────────────────────────────────
using System.Runtime.InteropServices;
using System.Text;

namespace KunClient.WinUI.Engine;

public static class EdlNative
{
    private const int MaxError = 512;

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kcv_edl_version(IntPtr buf, nuint bufSize);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kcv_edl_last_error(IntPtr buf, nuint bufSize);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern IntPtr kcv_edl_connect(IntPtr portName, KcvCancelCallback cancelCb, IntPtr cancelUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kcv_edl_sahara_get_identity(IntPtr handle, IntPtr buf, nuint bufSize);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_oplus_vip_discover(
        IntPtr directory, IntPtr storage, IntPtr preferredProgrammerPath, int recursive,
        IntPtr outJson, nuint outJsonSize);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_system_version(
        IntPtr handle, uint lun, ulong partitionStartSector, ulong partitionBytes,
        ushort sectorSize, int useSuper,
        KcvLogCallback logCb, IntPtr logUser,
        IntPtr outJson, nuint outJsonSize);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_flash_xml_analyze(
        IntPtr xmlPaths, nuint xmlCount, IntPtr outJson, nuint outJsonSize);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_flash_xml(
        IntPtr handle, IntPtr xmlPaths, nuint xmlCount,
        int allowProtected, IntPtr storage,
        KcvLogCallback logCb, IntPtr logUser,
        KcvProgressCallback progressCb, IntPtr progressUser,
        KcvCancelCallback cancelCb, IntPtr cancelUser,
        IntPtr outSummary, nuint outSummarySize);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_oplus_vip_init(
        IntPtr handle, IntPtr digestPath, IntPtr signaturePath,
        IntPtr storage, KcvLogCallback logCb, IntPtr logUser,
        KcvProgressCallback progressCb, IntPtr progressUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_sahara_upload_programmer(
        IntPtr handle, IntPtr programmerPath, int queryIdentity,
        KcvLogCallback logCb, IntPtr logUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_firehose_configure(
        IntPtr handle, IntPtr storage, KcvLogCallback logCb, IntPtr logUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_firehose_get_storage_info(
        IntPtr handle, uint lun, IntPtr outBytes, KcvLogCallback logCb, IntPtr logUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_firehose_read_gpt(
        IntPtr handle, uint lun, IntPtr outBuf, nuint outSize, KcvLogCallback logCb, IntPtr logUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_firehose_read_partition(
        IntPtr handle, ulong startSector, ulong sectors, uint lun, ushort sectorSize,
        KcvLogCallback logCb, IntPtr logUser,
        KcvProgressCallback progressCb, IntPtr progressUser,
        out IntPtr outData, out nuint outSize);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_firehose_erase(
        IntPtr handle, ulong startSector, ulong sectors, uint lun,
        ushort sectorSize, KcvLogCallback logCb, IntPtr logUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_firehose_program(
        IntPtr handle, ulong startSector, ulong sectors, uint lun,
        ushort sectorSize, IntPtr data, nuint size,
        KcvLogCallback logCb, IntPtr logUser,
        KcvProgressCallback progressCb, IntPtr progressUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_firehose_reboot(
        IntPtr handle, int toEdl, KcvLogCallback logCb, IntPtr logUser);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kcv_edl_free(IntPtr ptr);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kcv_edl_close(IntPtr handle);

    [DllImport("KunEdlNative.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern int kcv_edl_gpt_parse(
        IntPtr data, nuint size, uint sectorSize, uint lun,
        IntPtr partitionsOut, nuint maxPartitions, out nuint count);

    // ── 回调类型（C ABI 中以 void* user 透传指针） ─────────────────────────
    public delegate void KcvLogCallback(IntPtr message, IntPtr user);
    public delegate void KcvProgressCallback(ulong transferred, ulong total, IntPtr user);
    public delegate int KcvCancelCallback(IntPtr user);

    private static bool _probeAttempted;
    private static bool _probeOk;

    public static string? TryGetVersion()
    {
        try
        {
            IntPtr buf = Marshal.AllocHGlobal(64);
            try
            {
                kcv_edl_version(buf, 64);
                byte[] managed = new byte[64];
                Marshal.Copy(buf, managed, 0, managed.Length);
                string s = Encoding.UTF8.GetString(managed).TrimEnd('\0');
                return s.Length > 0 ? s : null;
            }
            finally { Marshal.FreeHGlobal(buf); }
        }
        catch { return null; }
    }

    public static bool IsAvailable()
    {
        if (_probeAttempted) return _probeOk;
        _probeAttempted = true;
        _probeOk = TryGetVersion() is not null;
        return _probeOk;
    }

    public static string LastError()
    {
        try
        {
            IntPtr buf = Marshal.AllocHGlobal(MaxError);
            try
            {
                kcv_edl_last_error(buf, (nuint)MaxError);
                byte[] managed = new byte[MaxError];
                Marshal.Copy(buf, managed, 0, managed.Length);
                return Encoding.UTF8.GetString(managed).TrimEnd('\0');
            }
            finally { Marshal.FreeHGlobal(buf); }
        }
        catch { return string.Empty; }
    }

    // ── 高层 API ─────────────────────────────────────────────────────

    public static IntPtr Connect(string portName, KcvCancelCallback? cancel = null, IntPtr cancelUser = default)
    {
        IntPtr p = Marshal.StringToCoTaskMemUTF8(portName);
        try
        {
            return kcv_edl_connect(p, cancel!, cancelUser);
        }
        finally { Marshal.FreeCoTaskMem(p); }
    }

    public static bool UploadProgrammer(
        IntPtr handle,
        string programmerPath,
        bool queryIdentity,
        KcvLogCallback? log = null,
        IntPtr logUser = default)
    {
        IntPtr p = Marshal.StringToCoTaskMemUTF8(programmerPath);
        try
        {
            int rc = kcv_edl_sahara_upload_programmer(handle, p, queryIdentity ? 1 : 0, log!, logUser);
            return rc == 1;
        }
        finally { Marshal.FreeCoTaskMem(p); }
    }

    public static Dictionary<string, string> GetIdentity(IntPtr handle)
    {
        var result = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        const int MaxBuf = 4096;
        IntPtr buf = Marshal.AllocHGlobal(MaxBuf);
        try
        {
            kcv_edl_sahara_get_identity(handle, buf, (nuint)MaxBuf);
            byte[] managed = new byte[MaxBuf];
            Marshal.Copy(buf, managed, 0, managed.Length);
            string json = Encoding.UTF8.GetString(managed).TrimEnd('\0');
            using var doc = System.Text.Json.JsonDocument.Parse(json);
            foreach (var kv in doc.RootElement.EnumerateObject())
            {
                switch (kv.Value.ValueKind)
                {
                    case System.Text.Json.JsonValueKind.String:
                        string v = kv.Value.GetString() ?? "";
                        if (v.Length > 0) result[kv.Name] = v;
                        break;
                    case System.Text.Json.JsonValueKind.Number:
                        result[kv.Name] = kv.Value.GetRawText();
                        break;
                }
            }
            return result;
        }
        catch { return result; }
        finally { Marshal.FreeHGlobal(buf); }
    }

    public sealed record VipPackageInfo(
        string ProgrammerPath,
        string DigestPath,
        string SignaturePath,
        IReadOnlyList<string> Candidates);

    public static VipPackageInfo? DiscoverVipPackage(
        string directory, string storage, string? preferredProgrammerPath = null, bool recursive = true)
    {
        const int MaxBuf = 8192;
        IntPtr dir = Marshal.StringToCoTaskMemUTF8(directory);
        IntPtr sto = Marshal.StringToCoTaskMemUTF8(storage == "emmc" ? "emmc" : "ufs");
        IntPtr pref = Marshal.StringToCoTaskMemUTF8(preferredProgrammerPath ?? "");
        IntPtr json = Marshal.AllocHGlobal(MaxBuf);
        try
        {
            int rc = kcv_edl_oplus_vip_discover(dir, sto, pref, recursive ? 1 : 0, json, (nuint)MaxBuf);
            if (rc != 1) return null;
            byte[] managed = new byte[MaxBuf];
            Marshal.Copy(json, managed, 0, managed.Length);
            string text = Encoding.UTF8.GetString(managed).TrimEnd('\0');
            using var doc = System.Text.Json.JsonDocument.Parse(text);
            var root = doc.RootElement;
            string programmer = root.GetProperty("programmer").GetString() ?? "";
            string digest = root.GetProperty("digest").GetString() ?? "";
            string signature = root.GetProperty("signature").GetString() ?? "";
            var candidates = new List<string>();
            if (root.TryGetProperty("candidates", out var cand) && cand.ValueKind == System.Text.Json.JsonValueKind.Array)
                foreach (var c in cand.EnumerateArray())
                    if (c.GetString() is { Length: > 0 } p) candidates.Add(p);
            if (programmer.Length == 0 || digest.Length == 0 || signature.Length == 0) return null;
            return new VipPackageInfo(programmer, digest, signature, candidates);
        }
        catch { return null; }
        finally
        {
            Marshal.FreeCoTaskMem(dir);
            Marshal.FreeCoTaskMem(sto);
            Marshal.FreeCoTaskMem(pref);
            Marshal.FreeHGlobal(json);
        }
    }

    public static bool VipInit(
        IntPtr handle, string digestPath, string signaturePath, string storage,
        KcvLogCallback? log = null, IntPtr logUser = default,
        KcvProgressCallback? progress = null, IntPtr progressUser = default)
    {
        IntPtr digest = Marshal.StringToCoTaskMemUTF8(digestPath);
        IntPtr signature = Marshal.StringToCoTaskMemUTF8(signaturePath);
        IntPtr sto = Marshal.StringToCoTaskMemUTF8(storage == "emmc" ? "emmc" : "ufs");
        try
        {
            return kcv_edl_oplus_vip_init(handle, digest, signature, sto,
                log!, logUser, progress!, progressUser) == 1;
        }
        finally
        {
            Marshal.FreeCoTaskMem(digest);
            Marshal.FreeCoTaskMem(signature);
            Marshal.FreeCoTaskMem(sto);
        }
    }

    public static Dictionary<string, string>? ReadSystemVersion(
        IntPtr handle, uint lun, ulong partitionStartSector, ulong partitionBytes,
        ushort sectorSize, bool useSuper,
        KcvLogCallback? log = null, IntPtr logUser = default)
    {
        const int MaxBuf = 16384;
        IntPtr json = Marshal.AllocHGlobal(MaxBuf);
        try
        {
            int rc = kcv_edl_system_version(handle, lun, partitionStartSector, partitionBytes,
                                            sectorSize, useSuper ? 1 : 0,
                                            log!, logUser, json, (nuint)MaxBuf);
            if (rc != 1) return null;
            byte[] managed = new byte[MaxBuf];
            Marshal.Copy(json, managed, 0, managed.Length);
            string text = Encoding.UTF8.GetString(managed).TrimEnd('\0');
            using var doc = System.Text.Json.JsonDocument.Parse(text);
            var result = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            foreach (var kv in doc.RootElement.EnumerateObject())
                if (kv.Value.ValueKind == System.Text.Json.JsonValueKind.String)
                {
                    string v = kv.Value.GetString() ?? "";
                    if (v.Length > 0) result[kv.Name] = v;
                }
            return result;
        }
        catch { return null; }
        finally { Marshal.FreeHGlobal(json); }
    }

    // ── rawprogram XML（分析 / 刷写）─────────────────────────────
    public sealed record FlashXmlEntry(string Label, string Filename, string ImagePath,
        uint Lun, ulong SectorCount, ulong SizeBytes, bool StartResolved, bool DynamicSuper);

    public sealed record FlashXmlPlanInfo(
        IReadOnlyList<FlashXmlEntry> Entries, IReadOnlyList<string> Warnings,
        ulong TotalBytes, bool SplitSuper, int SuperEntryCount, int DynamicSuperCount);

    public sealed record FlashXmlSummary(int Entries, ulong TotalBytes, int PatchesApplied, int SuperEntries);

    private static IntPtr BuildUtf8PointerArray(IReadOnlyList<string> paths)
    {
        IntPtr[] ptrs = new IntPtr[paths.Count];
        for (int i = 0; i < paths.Count; i++)
            ptrs[i] = Marshal.StringToCoTaskMemUTF8(paths[i]);
        IntPtr arr = Marshal.AllocCoTaskMem(IntPtr.Size * ptrs.Length);
        Marshal.Copy(ptrs, 0, arr, ptrs.Length);
        return arr;   // 调用方负责 FreeUtf8PointerArray
    }

    private static void FreeUtf8PointerArray(IntPtr arr, int count)
    {
        if (arr == IntPtr.Zero) return;
        IntPtr[] ptrs = new IntPtr[count];
        Marshal.Copy(arr, ptrs, 0, count);
        foreach (IntPtr p in ptrs) if (p != IntPtr.Zero) Marshal.FreeCoTaskMem(p);
        Marshal.FreeCoTaskMem(arr);
    }

    public static FlashXmlPlanInfo? AnalyzeXml(IReadOnlyList<string> xmlPaths)
    {
        if (xmlPaths.Count == 0) return null;
        const int MaxBuf = 262144;   // 256 KB，足够 100+ 条目
        IntPtr json = Marshal.AllocHGlobal(MaxBuf);
        IntPtr arr = IntPtr.Zero;
        try
        {
            arr = BuildUtf8PointerArray(xmlPaths);
            int rc = kcv_edl_flash_xml_analyze(arr, (nuint)xmlPaths.Count, json, (nuint)MaxBuf);
            if (rc != 1) return null;
            byte[] managed = new byte[MaxBuf];
            Marshal.Copy(json, managed, 0, managed.Length);
            string text = Encoding.UTF8.GetString(managed).TrimEnd('\0');
            using var doc = System.Text.Json.JsonDocument.Parse(text);
            var root = doc.RootElement;
            var entries = new List<FlashXmlEntry>();
            foreach (var e in root.GetProperty("entries").EnumerateArray())
            {
                entries.Add(new FlashXmlEntry(
                    e.GetProperty("label").GetString() ?? "",
                    e.GetProperty("filename").GetString() ?? "",
                    e.GetProperty("imagePath").GetString() ?? "",
                    (uint)e.GetProperty("lun").GetUInt64(),
                    e.GetProperty("sectorCount").GetUInt64(),
                    e.GetProperty("sizeBytes").GetUInt64(),
                    e.GetProperty("startResolved").GetBoolean(),
                    e.GetProperty("dynamicSuper").GetBoolean()));
            }
            var warnings = new List<string>();
            if (root.TryGetProperty("warnings", out var w) && w.ValueKind == System.Text.Json.JsonValueKind.Array)
                foreach (var item in w.EnumerateArray())
                    if (item.GetString() is { Length: > 0 } s) warnings.Add(s);
            return new FlashXmlPlanInfo(entries, warnings,
                root.GetProperty("totalBytes").GetUInt64(),
                root.GetProperty("splitSuper").GetBoolean(),
                root.GetProperty("superEntryCount").GetInt32(),
                root.GetProperty("dynamicSuperCount").GetInt32());
        }
        catch { return null; }
        finally
        {
            FreeUtf8PointerArray(arr, xmlPaths.Count);
            Marshal.FreeHGlobal(json);
        }
    }

    /// <summary>把 CancellationTokenSource 适配为原生取消回调（GCHandle 固定句柄随 using 释放）。</summary>
    public sealed class FlashCancel : IDisposable
    {
        private readonly GCHandle _handle;
        public IntPtr User { get; }
        public KcvCancelCallback Callback { get; }

        public FlashCancel(CancellationTokenSource cts)
        {
            _handle = GCHandle.Alloc(cts);
            User = GCHandle.ToIntPtr(_handle);
            Callback = static user =>
            {
                GCHandle h = GCHandle.FromIntPtr(user);
                return h.Target is CancellationTokenSource cts && cts.IsCancellationRequested ? 1 : 0;
            };
        }

        public void Dispose()
        {
            if (_handle.IsAllocated) _handle.Free();
            GC.SuppressFinalize(this);
        }
    }

    public static FlashXmlSummary? FlashXml(
        IntPtr handle, IReadOnlyList<string> xmlPaths, bool allowProtected, string storage,
        KcvLogCallback? log = null, IntPtr logUser = default,
        KcvProgressCallback? progress = null, IntPtr progressUser = default,
        FlashCancel? cancel = null)
    {
        if (xmlPaths.Count == 0) return null;
        const int SummaryBuf = 1024;
        IntPtr summary = Marshal.AllocHGlobal(SummaryBuf);
        IntPtr arr = IntPtr.Zero;
        IntPtr storagePtr = Marshal.StringToCoTaskMemUTF8(storage == "emmc" ? "emmc" : "ufs");
        try
        {
            arr = BuildUtf8PointerArray(xmlPaths);
            int rc = kcv_edl_flash_xml(handle, arr, (nuint)xmlPaths.Count,
                allowProtected ? 1 : 0, storagePtr,
                log!, logUser, progress!, progressUser,
                cancel?.Callback!, cancel?.User ?? IntPtr.Zero,
                summary, (nuint)SummaryBuf);
            if (rc != 1) return null;
            byte[] managed = new byte[SummaryBuf];
            Marshal.Copy(summary, managed, 0, managed.Length);
            string text = Encoding.UTF8.GetString(managed).TrimEnd('\0');
            using var doc = System.Text.Json.JsonDocument.Parse(text);
            var root = doc.RootElement;
            return new FlashXmlSummary(
                root.GetProperty("entries").GetInt32(),
                root.GetProperty("totalBytes").GetUInt64(),
                root.GetProperty("patchesApplied").GetInt32(),
                root.GetProperty("superEntries").GetInt32());
        }
        catch { return null; }
        finally
        {
            FreeUtf8PointerArray(arr, xmlPaths.Count);
            Marshal.FreeCoTaskMem(storagePtr);
            Marshal.FreeHGlobal(summary);
        }
    }

    public static bool Configure(IntPtr handle, string storage, KcvLogCallback? log = null, IntPtr logUser = default)
    {
        IntPtr s = Marshal.StringToCoTaskMemUTF8(storage);
        try { return kcv_edl_firehose_configure(handle, s, log!, logUser) == 1; }
        finally { Marshal.FreeCoTaskMem(s); }
    }

    public static bool GetStorageInfo(IntPtr handle, uint lun, out ulong bytes,
        KcvLogCallback? log = null, IntPtr logUser = default)
    {
        IntPtr outBytes = Marshal.AllocHGlobal(8);
        try
        {
            int rc = kcv_edl_firehose_get_storage_info(handle, lun, outBytes, log!, logUser);
            bytes = (ulong)Marshal.ReadInt64(outBytes);
            return rc == 1;
        }
        finally { Marshal.FreeHGlobal(outBytes); }
    }

    public static bool ReadGpt(IntPtr handle, uint lun, IntPtr outBuf, nuint outSize,
        KcvLogCallback? log = null, IntPtr logUser = default)
        => kcv_edl_firehose_read_gpt(handle, lun, outBuf, outSize, log!, logUser) == 1;

    public static byte[]? ReadGptSectors(IntPtr handle, uint lun)
    {
        const int SECTORS = 34;
        var buf = new byte[SECTORS * 512];
        IntPtr pinned = Marshal.AllocHGlobal(buf.Length);
        try
        {
            int ok = kcv_edl_firehose_read_gpt(handle, lun, pinned, (nuint)buf.Length, null, IntPtr.Zero);
            if (ok != 1) return null;
            Marshal.Copy(pinned, buf, 0, buf.Length);
            return buf;
        }
        finally { Marshal.FreeHGlobal(pinned); }
    }

    public static bool ErasePartition(
        IntPtr handle, ulong startSector, ulong sectors, uint lun, ushort sectorSize,
        KcvLogCallback? log = null, IntPtr logUser = default)
        => kcv_edl_firehose_erase(handle, startSector, sectors, lun, sectorSize, log!, logUser) == 1;

    public static bool Reboot(IntPtr handle, bool toEdl, KcvLogCallback? log = null, IntPtr logUser = default)
        => kcv_edl_firehose_reboot(handle, toEdl ? 1 : 0, log!, logUser) == 1;

    public static bool ReadPartition(
        IntPtr handle, ulong startSector, ulong sectors, uint lun, ushort sectorSize,
        KcvProgressCallback? progress, IntPtr progressUser,
        KcvLogCallback? log, IntPtr logUser,
        out byte[]? data, out bool ok)
    {
        int rc = kcv_edl_firehose_read_partition(
            handle, startSector, sectors, lun, sectorSize,
            log!, logUser,
            progress!, progressUser,
            out IntPtr outData, out nuint outSize);
        data = null;
        ok = false;
        if (rc != 1 || outData == IntPtr.Zero || outSize == 0)
        {
            if (outData != IntPtr.Zero) kcv_edl_free(outData);
            return false;
        }
        try
        {
            data = new byte[outSize];
            Marshal.Copy(outData, data, 0, (int)outSize);
            ok = true;
            kcv_edl_free(outData);
            return true;
        }
        finally
        {
            if (outData != IntPtr.Zero) kcv_edl_free(outData);
        }
    }

    public static bool ProgramPartition(
        IntPtr handle, ulong startSector, ulong sectors, uint lun, ushort sectorSize,
        byte[] data,
        KcvProgressCallback? progress = null, IntPtr progressUser = default,
        KcvLogCallback? log = null, IntPtr logUser = default)
    {
        IntPtr pinned = Marshal.AllocHGlobal(data.Length);
        try
        {
            Marshal.Copy(data, 0, pinned, data.Length);
            int rc = kcv_edl_firehose_program(handle, startSector, sectors, lun, sectorSize,
                                              pinned, (nuint)data.Length, log!, logUser, progress!, progressUser);
            return rc == 1;
        }
        finally { Marshal.FreeHGlobal(pinned); }
    }

    public static void Close(IntPtr handle) => kcv_edl_close(handle);
}
