#include "win_text.h"

#ifndef WIN32_LEAN_AND_MEAN
#  define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#  define NOMINMAX
#endif
#include <windows.h>

#include <climits>
#include <utility>
#include <vector>

// 实现注记（口径与理由见 win_text.h）：
//  · MB_ERR_INVALID_CHARS：非法 UTF-8 直接让 MultiByteToWideChar 返回 0，
//    而不是塞一个 U+FFFD 进去。路径转换必须「要么全对，要么失败」。
//  · WideCharToMultiByte 用 WC_ERR_INVALID_CHARS 同理（拒绝孤立代理项）。
//  · 长度上限 clamp 到 INT_MAX：两个 API 的计数参数都是 int，超过就是 UB。

namespace kc::installer {

bool utf8ToWide(const std::string& utf8, std::wstring* out)
{
    if (out == nullptr) return false;
    if (utf8.empty()) {
        out->clear();
        return true;
    }
    if (utf8.size() > static_cast<std::size_t>(INT_MAX)) return false;

    const int need = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8.data(),
                                         static_cast<int>(utf8.size()), nullptr, 0);
    if (need <= 0) return false;
    std::wstring buffer(static_cast<std::size_t>(need), L'\0');
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8.data(),
                            static_cast<int>(utf8.size()), buffer.data(), need)
        != need) {
        return false;
    }
    *out = std::move(buffer);
    return true;
}

bool wideToUtf8(const std::wstring& wide, std::string* out)
{
    if (out == nullptr) return false;
    if (wide.empty()) {
        out->clear();
        return true;
    }
    if (wide.size() > static_cast<std::size_t>(INT_MAX)) return false;

    const int need = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide.data(),
                                        static_cast<int>(wide.size()), nullptr, 0, nullptr,
                                        nullptr);
    if (need <= 0) return false;
    std::string buffer(static_cast<std::size_t>(need), '\0');
    if (WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide.data(),
                            static_cast<int>(wide.size()), buffer.data(), need, nullptr, nullptr)
        != need) {
        return false;
    }
    *out = std::move(buffer);
    return true;
}

} // namespace kc::installer
