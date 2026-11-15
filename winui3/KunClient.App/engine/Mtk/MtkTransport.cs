// ─────────────────────────────────────────────────────────────────────────────
//  MtkTransport —— MTK 协议字节通道抽象 + 串口实现（对齐 Qt MtkTransport.{h,cpp}）
//    · ITransport：纯字节流读写，协议层绑死在这里（单测可以换假设备）
//    · SerialTransport：Windows 下 BROM/DA 口都是 usbser 呈现的 COM 口
//    · 波特率 115200（与 kc::config engineMtkBaud 的默认值对齐）；写后有 ~3ms 间隙（丢包兼容）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO.Ports;

namespace KunClient.WinUI.Engine.Mtk;

internal interface ITransport : IDisposable
{
    bool Write(byte[] data);
    /// <summary>尽力读满 bytes 字节；超时返回已读到的部分（可能空）。不抛异常。</summary>
    byte[] ReadExact(int bytes, int timeoutMs);
    bool IsOpen { get; }
    string LastError { get; }

    /// <summary>单次写块上限（send_param 分块 / DA 上传）</summary>
    int MaxWritePacket { get; }

    void Clear();
}

internal sealed class SerialTransport : ITransport
{
    private SerialPort? _port;
    private readonly string _portName;
    private readonly int _baudRate;

    public const int MtkPacketDelayMs = 3;   // 对齐 kc::config::mtkPacketDelayMs（兼容丢包的线材/设备）

    public SerialTransport(string portName, int baudRate = 0)
    {
        _portName = portName;
        _baudRate = baudRate > 0 ? baudRate : MtkConst.BromBaud;
    }

    public static SerialTransport Open(string portName, int baudRate = 0)
    {
        var t = new SerialTransport(portName, baudRate);
        if (!t.OpenPort())
        {
            t.Dispose();
            throw new InvalidOperationException(t.LastError);
        }
        return t;
    }

    public bool OpenPort()
    {
        ClosePort();
        _lastError = null;
        try
        {
            _port = new SerialPort(_portName, _baudRate)
            {
                DataBits = 8,
                Parity = Parity.None,
                StopBits = StopBits.One,
                Handshake = Handshake.None,
                ReadTimeout = 2000,
                WriteTimeout = 2000,
            };
            _port.Open();
            _port.DiscardInBuffer();
            return true;
        }
        catch (Exception ex)
        {
            _lastError = "打开端口失败：" + ex.Message;
            ClosePort();
            return false;
        }
    }

    public void ClosePort()
    {
        try { if (_port?.IsOpen == true) _port.Close(); } catch { /* 已关 */ }
        try { _port?.Dispose(); } catch { }
        _port = null;
    }

    public void Dispose() => ClosePort();

    public bool Write(byte[] data)
    {
        if (_port is not { IsOpen: true }) return false;
        if (data.Length == 0) return true;             // 0 字节 = flush 边界（DA 上传里用），qt 侧是 flush()

        try
        {
            int offset = 0;
            while (offset < data.Length)
            {
                int n = data.Length - offset;
                if (n > 4096) n = 4096;
                _port.Write(data, offset, n);
                offset += n;
                if (MtkPacketDelayMs > 0) Thread.Sleep(MtkPacketDelayMs);
            }
            return true;
        }
        catch (Exception ex)
        {
            _lastError = "写端口失败：" + ex.Message;
            return false;
        }
    }

    public byte[] ReadExact(int bytes, int timeoutMs)
    {
        var result = new List<byte>(bytes);
        if (_port is not { IsOpen: true } || bytes <= 0) return result.ToArray();

        long deadline = Environment.TickCount64 + timeoutMs;
        while (result.Count < bytes)
        {
            int remaining = (int)(deadline - Environment.TickCount64);
            if (remaining <= 0) break;

            int want = Math.Min(bytes - result.Count, 4096);
            try
            {
                _port.ReadTimeout = remaining;
                var buffer = new byte[want];
                int n = _port.Read(buffer, 0, want);
                if (n > 0) result.AddRange(buffer[..n]);
            }
            catch (TimeoutException) { /* Qt 侧重试也整体等待直到 deadline */ }
            catch (InvalidOperationException) { break; }
        }
        return result.ToArray();
    }

    public bool IsOpen => _port?.IsOpen == true;

    private string? _lastError;
    public string LastError => _lastError ?? "端口未打开";

    public int MaxWritePacket => MtkConst.BromFallbackMaxPacket;

    public void Clear()
    {
        try { _port?.DiscardInBuffer(); } catch { /* 别当真 */ }
    }
}
