// swt::edl 可移植版 SerialTransport（Qt-free；Win32 COM 直控，语义对齐 Qt 版 SerialTransport.cpp）
//   · 115200 8N1 · DTR=1 · RTS=0 · SetupComm(4 MiB / 1 MiB)
//   · RX 缓冲区不随意清空（Sahara HELLO 可能随 open 立即到达）
#pragma once

#include "types.h"
#include "qtcompat.h"

#include <string>
#include <vector>
#include <atomic>
#include <chrono>

namespace swt::edl {

class SerialTransport final {
public:
    explicit SerialTransport(std::atomic_bool* cancelled = nullptr);
    ~SerialTransport();

    bool open(const std::string& portName, std::string* error);
    void close();
    [[nodiscard]] bool isOpen() const;
    [[nodiscard]] std::string portName() const;
    [[nodiscard]] std::string openDiagnostics() const;

    void clear();
    bool writeAll(const std::vector<uint8_t>& data, int timeoutMs, std::string* error);
    // 接受 std::string（内部字节原样下发）
    bool writeAll(const std::string& data, int timeoutMs, std::string* error) {
        return writeAll(std::vector<uint8_t>(data.begin(), data.end()), timeoutMs, error);
    }
    bool peekExactly(size_t size, std::vector<uint8_t>* output, int timeoutMs, std::string* error);
    bool readExactly(size_t size, std::vector<uint8_t>* output, int timeoutMs, std::string* error);
    // QByteArray 版本（内部以 std::string 承载）
    bool readExactly(size_t size, QByteArray* output, int timeoutMs, std::string* error) {
        std::vector<uint8_t> v;
        bool ok = readExactly(size, &v, timeoutMs, error);
        if (output) { output->assign(v.data(), v.size()); }
        return ok;
    }
    bool readUntil(const std::vector<uint8_t>& marker, std::vector<uint8_t>* output,
                   size_t maximumSize, int timeoutMs, std::string* error);
    bool readUntil(const std::vector<uint8_t>& marker, QByteArray* output,
                   size_t maximumSize, int timeoutMs, std::string* error) {
        std::vector<uint8_t> v;
        bool ok = readUntil(marker, &v, maximumSize, timeoutMs, error);
        if (output) { output->assign(v.data(), v.size()); }
        return ok;
    }

private:
    bool fillBuffer(int timeoutMs, std::string* error);
    bool wasCancelled(std::string* error) const;

#if defined(_WIN32)
    void* m_handle = nullptr;   // HANDLE
#endif
    std::vector<uint8_t> m_buffer;
    std::atomic_bool* m_cancelled = nullptr;
    std::string m_openDiagnostics;
    std::string m_portName;
};

} // namespace swt::edl
