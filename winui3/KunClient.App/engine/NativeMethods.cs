using System.Runtime.InteropServices;

namespace KunClient.WinUI.Engine;

/// <summary>
/// C++ 引擎桥（C ABI，P/Invoke）。
/// DLL 不入库：由 winui3/engine/engine_bridge.cpp 用 mingw64 构建
/// （g++ -shared -O2 -o KunClientEngine.dll engine_bridge.cpp -lbcrypt）。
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
}
