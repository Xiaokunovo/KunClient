using System.Runtime.InteropServices;

namespace KunClient.WinUI.Engine;

/// <summary>
/// C++ 引擎桥（C ABI，P/Invoke）。
/// DLL 不入库：由 winui3/engine/engine_bridge.cpp 用 mingw64 构建
/// （$env:PATH='E:\msys64\mingw64\bin;'+$env:PATH; g++ -shared -O2 -static -o KunClientEngine.dll engine_bridge.cpp -lbcrypt）。
/// </summary>
public static class NativeMethods
{
    /// <summary>引擎版本（UTF-8 静态字符串）。</summary>
    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern nint kc_engine_version();

    /// <summary>字节数组 SHA-256。成功返回 0。</summary>
    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl,
               CharSet = CharSet.Unicode, ExactSpelling = true)]
    public static extern int kc_engine_sha256_bytes(byte[] data, nuint length, byte[] outHash);

    /// <summary>文件 SHA-256（流式读取）。成功返回 0。</summary>
    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl,
               CharSet = CharSet.Unicode, ExactSpelling = true)]
    public static extern int kc_engine_sha256_file(string path, byte[] outHash);

    /// <summary>GPT 分区项（C ABI 结构，须与 engine_bridge.cpp 中 kc_gpt_entry_t 一致）。</summary>
    [StructLayout(LayoutKind.Sequential, Pack = 1)]
    public struct GptEntry
    {
        public ulong firstLba;
        public ulong lastLba;
        public ulong attributes;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 16)] public byte[] typeGuid;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 16)] public byte[] uniqueGuid;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 40)] public byte[] name;
    }

    /// <summary>从内存中的 GPT 镜像解析分区表。返回分区数；负数为错误码。</summary>
    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern int kc_engine_gpt_parse(
        byte[] gpt, int gptLen,
        [In, Out] GptEntry[] outEntries, int maxEntries);

    // ── UpdateService 核心：断点续传规划器 + CRC32 ─────────────────────
    [StructLayout(LayoutKind.Sequential, Pack = 1)]
    public struct Range { public ulong firstLba; public ulong lastLba; }

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern int kc_engine_range_plan(
        ulong totalBytes, ulong preferredSegmentBytes,
        [In, Out] Range[] outRanges, int maxRanges);

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern uint kc_engine_crc32(byte[] data, uint len);

    // ── Firehose 帧编解码 ───────────────────────────────────────────────
    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl, CharSet = CharSet.Ansi)]
    public static extern int kc_firehose_build_configure(
        string storageType, string target, uint maxPayloadBytes, uint sectorSize,
        [Out] byte[] outBuf, uint outBufSize);

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl, CharSet = CharSet.Ansi)]
    public static extern int kc_firehose_parse_response(
        [MarshalAs(UnmanagedType.LPStr)] string xml, uint len, out int outAck);
    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern uint kc_sahara_cmd_hello();

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern uint kc_sahara_cmd_hello_response();

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern uint kc_sahara_cmd_execute_request();

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern uint kc_sahara_cmd_execute_response();

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern uint kc_sahara_cmd_execute_data();

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern int kc_sahara_hello_response(
        uint mode, uint version, uint minVersion, [In, Out] byte[] outBuf48);

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern int kc_sahara_build(
        uint cmd, byte[]? payload, uint payloadLen,
        byte[] outBuf, uint outBufSize, out uint outLen);

    [DllImport("KunClientEngine.dll", CallingConvention = CallingConvention.Cdecl)]
    public static extern int kc_sahara_parse(
        byte[] data, uint len,
        out uint cmd, out IntPtr payload, out uint payloadLen);
}
