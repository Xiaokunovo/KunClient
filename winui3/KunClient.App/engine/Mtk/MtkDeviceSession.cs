// ─────────────────────────────────────────────────────────────────────────────
//  MtkDeviceSession —— MTK 设备会话编排（对齐 Qt MtkDeviceSession.{h,cpp}）
//    · openBrom：BROM 会话 → 握手 → GET_HW_CODE → hwCode
//    · bootDa：解析 DA → 选条目（hw code 最佳匹配）→ 上传 DA1 → JUMP_DA → 等 DA 枚举(0x2001)
//      → XFlash 握手 → connection agent（brom ⇒ 从 preloader 抠 EMI）→ BOOT_TO DA2
//    · DA 重新枚举后要换 COM 口（usbser 重绑定）→ reopenDaTransport 轮询 30×150ms
//    · 不含 libusb 直连路径（Qt 默认 KC_MTK_USB=0 时同样只走串口）；XML DA 路径与 Qt 一致：未实现
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;

namespace KunClient.WinUI.Engine.Mtk;

internal sealed class MtkDeviceSession
{
    private readonly Action<string, string> _log;        // (level, message)
    private readonly Func<bool>? _cancel;
    private readonly Action<long, long> _progress;       // (done, total) — 必填，页进度条用

    private string _comPort;
    private bool _usingUsb;                              // 本构建不支持（永远走串口）
    private BromSession? _brom;
    private XflashSession? _xflash;
    private ushort _hwCode;
    private bool _daReady;

    public MtkDeviceSession(string comPort, Action<string, string> log, Func<bool>? cancel, Action<long, long>? progress = null)
    {
        _comPort = comPort;
        _log = log;
        _cancel = cancel;
        _progress = progress ?? ((_, _) => { });
    }

    public string ComPort => _comPort;
    public ushort HwCode => _hwCode;
    public bool DaReady => _daReady && _xflash is not null && _xflash.IsUsable;
    public XflashSession? Xflash => _xflash;

    private void Log(string level, string message) => _log(level, message);

    private bool Cancelled => _cancel?.Invoke() == true;

    public static MtkDeviceSession? OpenBrom(string comPort, Action<string, string> log,
        Func<bool>? cancel, Action<long, long>? progress, out string? error)
    {
        error = null;
        if (cancel?.Invoke() == true) { error = "已取消"; return null; }

        ITransport? tp = null;
        try
        {
            tp = new SerialTransport(comPort);
            if (!((SerialTransport)tp).OpenPort())
            {
                error = $"打开 {comPort} 失败：{tp.LastError}";
                tp.Dispose();
                return null;
            }
        }
        catch (Exception ex)
        {
            error = $"打开 {comPort} 失败：{ex.Message}";
            tp?.Dispose();
            return null;
        }

        var session = new MtkDeviceSession(comPort, log, cancel, progress);
        session._brom = new BromSession(tp, log, cancel);

        if (!session._brom.Handshake(out string? hsError) || session.Cancelled)
        {
            error = session.Cancelled ? "已取消" : hsError;
            session.Dispose();
            return null;
        }

        if (!session._brom.GetHwCode(out ushort hwCode, out string? hwError) || session.Cancelled)
        {
            error = session.Cancelled ? "已取消" : hwError;
            session.Dispose();
            return null;
        }
        session._hwCode = hwCode;
        return session;
    }

    /// <summary>DA 重新枚举后重开传输（usbser 重新绑定后 COM 口号常常会变；轮询 30×150ms ≈ 4.5s）。</summary>
    private bool ReopenDaTransport(out string? error)
    {
        error = null;
        if (_brom is null) { error = "BROM 会话不存在"; return false; }
        string oldPort = _comPort;

        const int kPollRounds = 30;
        const int kPollIntervalMs = 150;
        bool daFound = false;
        bool sawDaWithoutPort = false;
        bool oldPortStillBrom = false;
        MtkDevice.MtkUsbDevice? liveDa = null;

        for (int i = 0; i < kPollRounds; i++)
        {
            if (Cancelled) { error = "已取消"; return false; }
            foreach (var device in MtkDevice.ScanDevices())
            {
                if (device.Stage != DeviceStage.Da) continue;
                if (device.ComPort.Length == 0) { sawDaWithoutPort = true; continue; }
                liveDa = device;
                daFound = true;
                break;
            }
            if (daFound) break;
            Thread.Sleep(kPollIntervalMs);
        }

        if (daFound && liveDa is not null)
        {
            bool samePort = oldPort.Length > 0
                && liveDa.ComPort.Equals(oldPort, StringComparison.OrdinalIgnoreCase);
            if (samePort)
            {
                // 原口号上重新枚举成 0x2001：旧句柄指向的设备实例已消失，必须关掉再开
                _brom.ReplaceTransport(null);
            }

            var tp = new SerialTransport(liveDa.ComPort);
            if (!tp.OpenPort())
            {
                error = $"打开 DA 口 {liveDa.ComPort} 失败：{tp.LastError}";
                tp.Dispose();
                return false;
            }
            _brom.ReplaceTransport(tp);
            _comPort = liveDa.ComPort;
            _usingUsb = false;
            Log("success", $"设备已切到 DA 口 {liveDa.ComPort}（PID 0x{liveDa.Pid:X4}{(samePort ? "，未换口号，已重新打开" : "")}）");
            return true;
        }

        // 没等到任一 DA 口：给出**能执行**的结论
        foreach (var device in MtkDevice.ScanDevices())
        {
            if (device.ComPort.Equals(oldPort, StringComparison.OrdinalIgnoreCase)
                && device.Stage is DeviceStage.Brom or DeviceStage.Preloader)
            {
                oldPortStillBrom = true;
                break;
            }
        }
        if (sawDaWithoutPort)
            error = "设备已进入 DA（PID 0x2001）但没有分到 COM 口：请检查 MTK USB 驱动（设备管理器无感叹号）后重新插拔重试";
        else if (oldPortStillBrom)
            error = "跳转 DA 后没有等到 DA 口（PID 0x2001）。请重新插拔进入 BROM 后重试";
        else
            error = $"跳转 DA 后没有等到 DA 口（PID 0x2001），原口 {oldPort} 上也没有 DA 设备。请重新插拔进入 BROM 后重试";
        return false;
    }

    private bool PickDaEntry(string daPath, out List<DaEntry> entries, out int pickedIndex, out string? error)
    {
        entries = new List<DaEntry>();
        pickedIndex = -1;
        error = null;

        if (!DaFile.Parse(daPath, out List<DaEntry> parsed, out string? parseError))
        {
            error = "解析 DA 文件失败：" + parseError;
            return false;
        }
        DaEntry? picked = DaFile.PickForHwCode(parsed, _hwCode, out string? why);
        if (picked is null)
        {
            error = "找不到匹配的 DA 条目：" + why;
            return false;
        }
        int index = parsed.IndexOf(picked);
        DaEntry chosen = parsed[index];
        if (chosen.Da1 is null || chosen.Da2 is null)
        {
            error = "DA 条目缺少 region[1]/region[2]（DA1/DA2）";
            return false;
        }
        Log("info",
            $"选用 DA 条目 hw=0x{chosen.HwCode:X4} hwver=0x{chosen.HwVersion:X4} swver=0x{chosen.SwVersion:X4}" +
            $"（DA1 @0x{chosen.Da1.StartAddr:X8} / DA2 @0x{chosen.Da2.StartAddr:X8}{(chosen.V6 ? " [v6]" : "")}）");

        entries = parsed;
        pickedIndex = index;
        return true;
    }

    private bool UploadDa1AndJump(string daPath, DaEntry entry, out string? error)
    {
        DaRegion? da1 = entry.Da1;
        if (da1 is null) { error = "DA 条目缺少 region[1]（DA1）"; return false; }

        if (!DaFile.ReadRegion(daPath, da1, out byte[] da1Data, out string? regionError))
        {
            error = "读取 DA1 失败：" + regionError;
            return false;
        }
        if (!_brom!.SendDa(da1.StartAddr, da1Data, da1.SigLen, out error)) return false;
        if (!_brom!.JumpDa(da1.StartAddr, out error)) return false;

        // JUMP_DA 后设备会以 PID 0x2001 重新枚举 — 换口号是所有 DA 路径共有的
        return ReopenDaTransport(out error);
    }

    public bool BootDa(string daPath, string preloaderPath, out string? error)
    {
        error = null;
        if (_brom is null) { error = "BROM 会话不存在"; return false; }
        if (Cancelled) { error = "已取消"; return false; }
        if (DaReady) return true;
        if (_xflash is not null)
        {
            // JUMP_DA 成功后 BROM RAW 通道已交给 DA；主机旧 transport 帧边界不再可信
            error = "DA 会话已失效且 BROM 通道不可复用：请把设备重新插拔回 BROM（关机后按住音量键插入），再重新连接";
            return false;
        }

        if (!PickDaEntry(daPath, out List<DaEntry> entries, out int pickedIndex, out error)) return false;
        DaEntry entry = entries[pickedIndex];
        DaRegion da1 = entry.Da1!;
        DaRegion da2 = entry.Da2!;

        // DA1 上传 + 跳转 + 换 DA 口 — 失败路径必须清理（BootAttempt 语义，照本文件 Qt 口径实现）
        if (!UploadDa1AndJump(daPath, entry, out error))
        {
            DisposeTransportChain();
            return false;
        }

        // DA2 握手（XFlash 二进制路径）
        _xflash = new XflashSession(_brom.Transport, (lvl, msg) => _log(lvl, msg), _cancel, _progress);

        if (!_xflash.WaitDaReady(out error)) { DisposeTransportChain(); return false; }
        if (!_xflash.HandshakeStage2(out error)) { DisposeTransportChain(); return false; }

        // connection agent：BROM → DA 时需要 DRAM 参数
        bool agentOk = _xflash.GetConnectionAgent(out string? agent, out error);
        if (!agentOk) { DisposeTransportChain(); return false; }
        Log("info", $"DA 连接代理：{(string.IsNullOrWhiteSpace(agent) ? "(空)" : agent)}");
        if (string.Equals(agent?.Trim(), "brom", StringComparison.OrdinalIgnoreCase))
        {
            byte[] emi = Array.Empty<byte>();
            if (preloaderPath.Length > 0 && File.Exists(preloaderPath))
            {
                try
                {
                    byte[] pre = File.ReadAllBytes(preloaderPath);
                    emi = DaFile.ExtractEmiFromPreloader(pre);
                }
                catch { emi = Array.Empty<byte>(); }
            }
            if (emi.Length > 0)
            {
                if (!_xflash.SendEmi(emi, out error)) { DisposeTransportChain(); return false; }
            }
            else
            {
                Log("warning", "该平台需要 EMI（DRAM 参数），但没从 preloader 里抠出来 —— " +
                    "请在 scatter 里为 PRELOADER 分区指上正确的 preloader 镜像后重试");
            }
        }

        // 引导 DA2（尾部签名要去掉，对齐 Qt：chop sigLen）
        if (!DaFile.ReadRegion(daPath, da2, out byte[] da2Data, out string? regionError))
        {
            error = "读取 DA2 失败：" + regionError;
            DisposeTransportChain();
            return false;
        }
        if (da2.SigLen > 0 && da2.SigLen < (uint)da2Data.Length)
            da2Data = da2Data[..(da2Data.Length - (int)da2.SigLen)];
        Log("info", $"正在引导 DA2（{da2Data.Length} 字节 → 0x{da2.StartAddr:X8}）");
        if (!_xflash.BootTo(da2.StartAddr, da2Data, 500, out error)) { DisposeTransportChain(); return false; }

        // SLA 状态
        bool sla = false;
        if (_xflash.SlaEnabledStatus(out bool slaValue, out _) && slaValue)
        {
            Log("warning", "设备报告 DA SLA 已启用 —— 本实现不执行 SLA 签名握手。" +
                "若后续读写返回 Security 域错误，即为此因，需换用已解锁 / 无 SLA 的 DA");
        }

        if (!_xflash.SetResetKey(0x68, out error)) { DisposeTransportChain(); return false; }        // 默认复位键
        if (!_xflash.SetChecksumLevel(0x0, out error)) { DisposeTransportChain(); return false; }    // 与官方相同的校验级别

        if (!_xflash.GetDaVersion(out string? daVersion, out error)) { DisposeTransportChain(); return false; }
        if (!string.IsNullOrWhiteSpace(daVersion))
            Log("info", $"DA 版本：{daVersion}");
        if (Cancelled) { error = "已取消"; DisposeTransportChain(); return false; }

        _daReady = true;
        Log("success", "DA 已就绪，可以开始刷入 / 读回");
        return true;
    }

    /// <summary>失败路径清理：先删借用 transport 的 DA 会话，最后删拥有 transport 的 BROM（顺序不能反）。</summary>
    private void DisposeTransportChain()
    {
        _xflash = null;
        _brom = null;     // BromSession 持有并释放 transport
    }

    public void Dispose() => DisposeTransportChain();

    public bool ShutdownDevice(out string? error)
    {
        error = null;
        if (_xflash is null) { Log("info", "DA 会话为空，无需 SHUTDOWN"); return true; }
        return _xflash.Shutdown(out error);
    }
}
