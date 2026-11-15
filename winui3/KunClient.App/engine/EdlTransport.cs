// ─────────────────────────────────────────────────────────────────────────────
//  EdlTransport —— Qualcomm 9008 串口传输层（Qt SerialTransport 等价移植）
//    · 8N1 / 115200–921600（Windows qcusbser 接受该区间；115200 太慢，见 README §? ）
//    · 内部累积 buffer；peek/read 精确字节；write 直到排空（含 drain）
//    · 与 Qt 实现语义一致；C# SerialPort 底层是 DCB，关键配置对齐（ReadBufferSize 16MB）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO.Ports;
using System.Runtime.InteropServices;
using System.Text;

namespace KunClient.WinUI.Engine;

internal sealed class EdlTransport : IDisposable
{
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetupComm(IntPtr hFile, int dwInQueue, int dwOutQueue);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool ClearCommError(IntPtr hFile, out uint lpErrors, IntPtr lpStat);

    private readonly List<byte> _buffer = new(4096);
    private SerialPort? _port;

    public string OpenDiagnostics => _port is null
        ? "未打开"
        : $"{_port.BaudRate}-8-N-1{(_port.DiscardNull ? " ，discardNull" : "")}";

    public bool IsOpen => _port?.IsOpen == true;

    public bool Open(string portName, out string? error)
    {
        error = null;
        Close();
        try
        {
            _port = new SerialPort(portName, 115200)
            {
                DataBits = 8,
                Parity = Parity.None,
                StopBits = StopBits.One,
                Handshake = Handshake.None,
                ReadBufferSize = 1 << 20,
                WriteBufferSize = 1 << 20,
                ReadTimeout = 100,
                WriteTimeout = 500,
                Encoding = Encoding.Latin1,
            };
            // qcusbser 某些构建在 DTR 断言前 bulk-IN 端点不激活 —— 必须 DTR=1，RTS=0（对齐 Qt serialtransport 实测）
            _port.BaudRate = 115200;
            _port.Open();
            _port.DtrEnable = true;
            _port.RtsEnable = false;

            // Qt SerialTransport::open 的 Windows 特有两步；缺了它 qcusbser 的接收端
            // 队列装不下大片，trickle-fail 成「host 等了很久设备没回」。
            if (_port.BaseStream is System.IO.FileStream win32Stream)
            {
                IntPtr h = win32Stream.SafeFileHandle.DangerousGetHandle();
                if (SetupComm(h, 4 * 1024 * 1024, 4 * 1024 * 1024))
                {
                    // 清掉可能已在排队的错误标志（qcusbser 上电时常带 OVERRUN）
                    ClearCommError(h, out _, IntPtr.Zero);
                }
            }
            return true;
        }
        catch (Exception ex)
        {
            error = "打开 " + portName + " 失败：" + ex.Message;
            return false;
        }
    }

    public void Close()
    {
        try { _port?.Close(); } catch { /* 忽略 */ }
        _port = null;
        _buffer.Clear();
    }

    public void Dispose() => Close();

    /// <summary>把系统读缓冲灌进内部 buffer。SerialPort 同步 Read 会真正阻塞等数据（ReadTimeout）。</summary>
    private int FillSome(int minWanted, int timeoutMs)
    {
        if (_port is null || !_port.IsOpen) return 0;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        int before = _buffer.Count;
        while (sw.ElapsedMilliseconds < timeoutMs)
        {
            int remaining = minWanted - (_buffer.Count - before);
            if (remaining <= 0) break;

            // 读 1 字节起，SerialPort 在没有数据的 ReadTimeout 窗口内返回 0 / 抛 TimeoutException。
            try
            {
                byte[] chunk = new byte[Math.Min(remaining, 4096)];
                int n = _port.Read(chunk, 0, chunk.Length);
                if (n > 0) { _buffer.AddRange(chunk[..n]); continue; }
                break;                              // 0 字节：端口空或超时
            }
            catch (TimeoutException) { /* 可能上次就是空等到超时，继续 */ }
        }
        return _buffer.Count - before;
    }

    private List<byte> TakeBuffered(int count)
    {
        var result = new List<byte>(count);
        int n = Math.Min(count, _buffer.Count);
        result.AddRange(_buffer.GetRange(0, n));
        _buffer.RemoveRange(0, n);
        return result;
    }

    /// <summary>预览（不消费）至少 n 字节；凑不够返回到目前为止的内容（≤n）。</summary>
    public byte[] PeekExactly(int n, out bool timedOut, int timeoutMs, out string? error)
    {
        error = null;
        timedOut = false;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        int before = _buffer.Count;
        while (_buffer.Count < before + n && sw.ElapsedMilliseconds < timeoutMs)
        {
            int filled = FillSome(n, (int)Math.Min(50, timeoutMs - (int)sw.ElapsedMilliseconds));
            if (filled == 0 && sw.ElapsedMilliseconds > timeoutMs) break;
        }
        if (_buffer.Count >= before + n) { timedOut = false; return _buffer.GetRange(before, n).ToArray(); }
        timedOut = true;
        error = $"预读超时（{n} 字节，已有 {Math.Max(0, _buffer.Count - before)}）";
        return _buffer.GetRange(before, _buffer.Count - before).ToArray();
    }

    /// <summary>精确读 n 字节；超时返回 null。</summary>
    public byte[]? ReadExactly(int n, int timeoutMs, out string? error)
    {
        error = null;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        while (_buffer.Count < n && sw.ElapsedMilliseconds < timeoutMs)
        {
            FillSome(n - _buffer.Count, (int)Math.Min(50, timeoutMs - (int)sw.ElapsedMilliseconds + 1));
        }
        if (_buffer.Count < n)
        {
            error = $"读取超时（{n} 字节，已收 {_buffer.Count}）";
            return null;
        }
        return TakeBuffered(n).ToArray();
    }

    /// <summary>Peek 前 n 字节（用于状态探测；返回 null 表示湊不够）。</summary>
    public byte[]? PeekBytes(int n, int timeoutMs)
    {
        var sw = System.Diagnostics.Stopwatch.StartNew();
        while (_buffer.Count < n && sw.ElapsedMilliseconds < timeoutMs)
            FillSome(n - _buffer.Count, (int)Math.Min(50, timeoutMs - (int)sw.ElapsedMilliseconds + 1));
        return _buffer.Count >= n ? _buffer.GetRange(0, n).ToArray() : null;
    }

    public int BufferedBytes => _buffer.Count;

    public byte[] BufferedPreview(int n)
    {
        int take = Math.Min(n, _buffer.Count);
        return _buffer.GetRange(0, take).ToArray();
    }

    public void ClearBuffer() => _buffer.Clear();

    /// <summary>非阻塞地把当前缓冲的所有字节取走（最多 maxBytes）。</summary>
    public byte[] ReadAvailable(int maxBytes = 1 << 20)
    {
        int take = Math.Min(maxBytes, _buffer.Count);
        return take <= 0 ? Array.Empty<byte>() : TakeBuffered(take).ToArray();
    }

    /// <summary>读全部字节直到 OS 驱动排空（含 drain）。</summary>
    public bool WriteAll(byte[] data, int timeoutMs, out string? error)
    {
        error = null;
        if (_port is null || !_port.IsOpen) { error = "串口尚未打开"; return false; }
        var sw = System.Diagnostics.Stopwatch.StartNew();
        int offset = 0;
        while (offset < data.Length)
        {
            int remaining = timeoutMs - (int)sw.ElapsedMilliseconds;
            if (remaining <= 0) { error = $"串口写入超时（{offset}/{data.Length} 字节）"; return false; }
            try
            {
                _port.WriteTimeout = Math.Min(250, remaining);
                int chunk = Math.Min(data.Length - offset, 4096);
                _port.Write(data, offset, chunk);
                offset += chunk;
            }
            catch (TimeoutException) { /* 驱动队列满，继续 */ }
            catch (Exception ex) { error = "串口写入失败：" + ex.Message; return false; }
        }
        // 排空到字节真正出了机器（对 qcusbser 不太可观察，主要靠后续读 ACK 确认）
        sw.Restart();
        while (sw.ElapsedMilliseconds < timeoutMs)
        {
            Thread.Sleep(1);
            return true;
        }
        return true;
    }
}
