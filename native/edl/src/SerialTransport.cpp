#include "edl/SerialTransport.h"

#if defined(_WIN32)
#define NOMINMAX
#include <windows.h>
#endif

#include <chrono>
#include <cstring>

namespace swt::edl {

static int64_t nowMs()
{
    return std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now().time_since_epoch()).count();
}

SerialTransport::SerialTransport(std::atomic_bool* cancelled)
    : m_cancelled(cancelled)
{
}

SerialTransport::~SerialTransport()
{
    close();
}

bool SerialTransport::open(const std::string& portName, std::string* error)
{
    close();
#if !defined(_WIN32)
    if (error) *error = "当前平台不支持";
    return false;
#else
    // 与 Qt 版一致：\.\COMx 形式；115200 8N1；DTR=1 RTS=0
    const std::string path = "\\\\.\\" + portName;
    const HANDLE handle = ::CreateFileA(path.c_str(), GENERIC_READ | GENERIC_WRITE,
                                        0, nullptr, OPEN_EXISTING, 0, nullptr);
    if (handle == INVALID_HANDLE_VALUE) {
        if (error) *error = "打开 " + portName + " 失败（CreateFile=" +
                            std::to_string(::GetLastError()) + "）";
        return false;
    }

    ::SetupComm(handle, 4 * 1024 * 1024, 1024 * 1024);

    DCB dcb{};
    dcb.DCBlength = sizeof(dcb);
    if (!::GetCommState(handle, &dcb)) {
        if (error) *error = "GetCommState 失败=" + std::to_string(::GetLastError());
        ::CloseHandle(handle);
        return false;
    }
    dcb.BaudRate = CBR_115200;
    dcb.ByteSize = 8;
    dcb.Parity = NOPARITY;
    dcb.StopBits = ONESTOPBIT;
    dcb.fOutxCtsFlow = FALSE;
    dcb.fOutxDsrFlow = FALSE;
    dcb.fDtrControl = DTR_CONTROL_ENABLE;
    dcb.fOutX = FALSE;
    dcb.fInX = FALSE;
    dcb.fRtsControl = RTS_CONTROL_DISABLE;
    if (!::SetCommState(handle, &dcb)) {
        if (error) *error = "SetCommState 失败=" + std::to_string(::GetLastError());
        ::CloseHandle(handle);
        return false;
    }

    COMMTIMEOUTS to{};
    to.ReadIntervalTimeout = MAXDWORD;   // 立即返回已有字节
    to.ReadTotalTimeoutMultiplier = 0;
    to.ReadTotalTimeoutConstant = 0;
    to.WriteTotalTimeoutMultiplier = 0;
    to.WriteTotalTimeoutConstant = 0;
    ::SetCommTimeouts(handle, &to);

    DWORD err = 0;
    COMSTAT st{};
    ::ClearCommError(handle, &err, &st);   // 只清错误标志，不清 RX 缓冲（见头文件注释）

    m_handle = handle;
    m_portName = portName;
    m_buffer.clear();
    m_openDiagnostics = "115200 8N1 · DTR=1 · RTS=0 · SetupComm(4 MiB / 1 MiB)";
    return true;
#endif
}

void SerialTransport::close()
{
#if defined(_WIN32)
    if (m_handle) {
        ::CloseHandle(static_cast<HANDLE>(m_handle));
        m_handle = nullptr;
    }
#endif
    m_buffer.clear();
    m_portName.clear();
    m_openDiagnostics.clear();
}

bool SerialTransport::isOpen() const
{
#if defined(_WIN32)
    return m_handle != nullptr;
#else
    return false;
#endif
}

std::string SerialTransport::portName() const { return m_portName; }
std::string SerialTransport::openDiagnostics() const { return m_openDiagnostics; }

void SerialTransport::clear()
{
    m_buffer.clear();
#if defined(_WIN32)
    if (m_handle) {
        ::PurgeComm(static_cast<HANDLE>(m_handle), PURGE_RXABORT | PURGE_RXCLEAR | PURGE_TXABORT | PURGE_TXCLEAR);
    }
#endif
}

bool SerialTransport::wasCancelled(std::string* error) const
{
    if (m_cancelled && m_cancelled->load(std::memory_order_relaxed)) {
        if (error) *error = "操作已取消";
        return true;
    }
    return false;
}

bool SerialTransport::writeAll(const std::vector<uint8_t>& data, int timeoutMs, std::string* error)
{
#if !defined(_WIN32)
    if (error) *error = "当前平台不支持";
    return false;
#else
    if (!m_handle) { if (error) *error = "串口未打开"; return false; }

    const int64_t deadline = nowMs() + timeoutMs;
    size_t written = 0;
    while (written < data.size()) {
        if (wasCancelled(error)) return false;
        DWORD chunk = 0;
        const DWORD want = static_cast<DWORD>(data.size() - written);
        if (!::WriteFile(static_cast<HANDLE>(m_handle), data.data() + written, want, &chunk, nullptr)) {
            if (error) *error = "串口写失败（GetLastError=" + std::to_string(::GetLastError()) + "）";
            return false;
        }
        if (chunk == 0) {
            if (nowMs() >= deadline) {
                if (error) *error = "写超时（" + std::to_string(written) + "/" + std::to_string(data.size()) + " B）";
                return false;
            }
            ::Sleep(1);
            continue;
        }
        written += chunk;
        if (nowMs() >= deadline) {
            if (error) *error = "写超时（" + std::to_string(written) + "/" + std::to_string(data.size()) + " B）";
            return false;
        }
    }
    return true;
#endif
}

bool SerialTransport::fillBuffer(int timeoutMs, std::string* error)
{
    if (wasCancelled(error)) return false;
#if !defined(_WIN32)
    if (error) *error = "当前平台不支持";
    return false;
#else
    uint8_t tmp[16384];
    DWORD bytesRead = 0;
    if (!::ReadFile(static_cast<HANDLE>(m_handle), tmp, sizeof(tmp), &bytesRead, nullptr)) {
        if (error) *error = "读失败（GetLastError=" + std::to_string(::GetLastError()) + "）";
        return false;
    }
    if (bytesRead > 0) {
        m_buffer.insert(m_buffer.end(), tmp, tmp + bytesRead);
    }
    return true;
#endif
}

static int64_t elapsedMs(int64_t start) { return nowMs() - start; }

bool SerialTransport::readExactly(size_t size, std::vector<uint8_t>* output, int timeoutMs, std::string* error)
{
    if (!output) { if (error) *error = "读取参数错误"; return false; }
    int64_t start = nowMs();
    while (m_buffer.size() < size) {
        if (elapsedMs(start) >= timeoutMs) {
            if (error) *error = "读取超时（" + std::to_string(m_buffer.size()) + "/" + std::to_string(size) + " B）";
            return false;
        }
        if (!fillBuffer(timeoutMs - (int)elapsedMs(start), error)) return false;
        if (m_buffer.size() < size) ::Sleep(1);
    }
    output->assign(m_buffer.begin(), m_buffer.begin() + size);
    m_buffer.erase(m_buffer.begin(), m_buffer.begin() + size);
    return true;
}

bool SerialTransport::peekExactly(size_t size, std::vector<uint8_t>* output, int timeoutMs, std::string* error)
{
    if (!output) { if (error) *error = "读取参数错误"; return false; }
    int64_t start = nowMs();
    while (m_buffer.size() < size) {
        if (elapsedMs(start) >= timeoutMs) {
            if (error) *error = "窥探超时（" + std::to_string(m_buffer.size()) + "/" + std::to_string(size) + " B）";
            return false;
        }
        if (!fillBuffer(timeoutMs - (int)elapsedMs(start), error)) return false;
        if (m_buffer.size() < size) ::Sleep(1);
    }
    output->assign(m_buffer.begin(), m_buffer.begin() + size);
    return true;
}

bool SerialTransport::readUntil(const std::vector<uint8_t>& marker, std::vector<uint8_t>* output,
                                size_t maximumSize, int timeoutMs, std::string* error)
{
    if (!output || marker.empty()) { if (error) *error = "readUntil 参数错误"; return false; }
    int64_t start = nowMs();
    for (;;) {
        for (size_t pos = 0; pos + marker.size() <= m_buffer.size(); ++pos) {
            if (std::memcmp(m_buffer.data() + pos, marker.data(), marker.size()) == 0) {
                size_t frameSize = pos + marker.size();
                output->assign(m_buffer.begin(), m_buffer.begin() + frameSize);
                m_buffer.erase(m_buffer.begin(), m_buffer.begin() + frameSize);
                return true;
            }
        }
        if (m_buffer.size() > maximumSize) {
            if (error) *error = "帧过大（超过 " + std::to_string(maximumSize) + " B）";
            return false;
        }
        if (elapsedMs(start) >= timeoutMs) {
            if (error) *error = "等待帧超时";
            return false;
        }
        if (!fillBuffer(timeoutMs - (int)elapsedMs(start), error)) return false;
        ::Sleep(1);
    }
}

} // namespace swt::edl
