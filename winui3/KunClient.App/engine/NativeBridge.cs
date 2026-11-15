using System.Runtime.InteropServices;
using System.Text;

namespace KunClient.WinUI.Engine;

/// <summary>
/// KunClientBridge.dll —— C ABI 共享库，复用现有 Qt 登录/订阅路径。
/// 一次调用 = 一次完整操作（登录/下单/兑换/试用），全部基于现成的 HTTPS+AES-GCM+签名栈。
/// </summary>
public static class Native
{
    [DllImport("KunClientBridge.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kc_auth_state_json(byte[] outBuf, int outBufSize);

    [DllImport("KunClientBridge.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kc_sub_state_json(byte[] outBuf, int outBufSize);

    [DllImport("KunClientBridge.dll", CallingConvention = CallingConvention.Cdecl,
               CharSet = CharSet.Unicode)]
    private static extern void kc_auth_login(
        string user, string password, bool remember,
        byte[] outBuf, int outBufSize);

    [DllImport("KunClientBridge.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kc_auth_logout();

    [DllImport("KunClientBridge.dll", CallingConvention = CallingConvention.Cdecl,
               CharSet = CharSet.Unicode)]
    private static extern void kc_sub_redeem(
        string code, byte[] outBuf, int outBufSize);

    [DllImport("KunClientBridge.dll", CallingConvention = CallingConvention.Cdecl)]
    private static extern void kc_sub_trial(byte[] outBuf, int outBufSize);

    [DllImport("KunClientBridge.dll", CallingConvention = CallingConvention.Cdecl,
               CharSet = CharSet.Unicode)]
    private static extern void kc_sub_order(
        string planCode, byte[] outBuf, int outBufSize);

    private static string ReadJson(byte[] buf)
        => Encoding.UTF8.GetString(buf).TrimEnd('\0');

    /// <summary>当前账号登录态（不触发网络，读缓存快照）。</summary>
    public static string AuthState()
    {
        var buf = new byte[4096];
        kc_auth_state_json(buf, buf.Length);
        return ReadJson(buf);
    }

    /// <summary>当前订阅/权益状态（不触发网络，读缓存快照）。</summary>
    public static string SubState()
    {
        var buf = new byte[4096];
        kc_sub_state_json(buf, buf.Length);
        return ReadJson(buf);
    }

    /// <summary>登录同步返回。</summary>
    public static string AuthLogin(string user, string password, bool remember)
    {
        var buf = new byte[4096];
        kc_auth_login(user, password, remember, buf, buf.Length);
        return ReadJson(buf);
    }

    /// <summary>登出（同步/无返回）。</summary>
    public static void AuthLogout() => kc_auth_logout();

    /// <summary>兑换码同步返回。</summary>
    public static string SubRedeem(string code)
    {
        var buf = new byte[4096];
        kc_sub_redeem(code, buf, buf.Length);
        return ReadJson(buf);
    }

    /// <summary>试用同步返回。</summary>
    public static string SubTrial()
    {
        var buf = new byte[4096];
        kc_sub_trial(buf, buf.Length);
        return ReadJson(buf);
    }

    /// <summary>下单同步返回。</summary>
    public static string SubOrder(string planCode)
    {
        var buf = new byte[4096];
        kc_sub_order(planCode, buf, buf.Length);
        return ReadJson(buf);
    }
}
