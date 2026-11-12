#!/usr/bin/env python3
"""把 resources/light.qss 的写死色值换成 %TOKEN% 占位符，生成单一模板 resources/app.qss。

为什么需要这一步（而不是手抄 700 行）：
  旧实现 light.qss / dark.qss 各写一份，共 111 个写死 hex。两边的同一条规则
  只要有人改了一边没改另一边，浅/深主题就开始漂移 —— 历史上是常态。
  改成「一份模板 + 令牌表」之后，深色只是换令牌值，结构不重复。

映射规则：
  · 旧 hex → 语义令牌（相近的色合并，比如 #F4F6F9/#EFF2F7/#F2F4F8 都是「悬停面」）
  · 旧 rgba 字面量 → 也换成令牌（滚动条把手、遮罩等）
  · 圆角统一提到产品风档位（卡片 16 / 控件 10 / 对话框 20）

用法：
  python tools/gen-qss-tokens.py            # 生成 resources/app.qss
  python tools/gen-qss-tokens.py --check    # 只报告未映射的色值，不写文件
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "src" / "cpp" / "resources" / "light.qss"
OUT = ROOT / "src" / "cpp" / "resources" / "app.qss"

# ---------------------------------------------------------------- 旧色 → 令牌
HEX_MAP = {
    # 表面分层
    "#F5F6F8": "%BG%",          # 页面底
    "#F7F9FB": "%BG%",          # 对话框底（与页面同层）
    "#FFFFFF": "%SURFACE%",     # 卡片 / 输入框底
    "#FAFBFC": "%SURFACE2%",    # 次级面：表头、日志底、只读框
    "#F7F8FA": "%SURFACE2%",
    "#F7F9FC": "%SURFACE2%",
    "#F4F6F9": "%SURFACE3%",    # 三级面：悬停 / 禁用
    "#EFF2F7": "%SURFACE3%",
    "#F2F4F8": "%SURFACE3%",
    "#EEF2F8": "%SURFACE3%",
    "#E5EAF0": "%SURFACE3%",
    "#F0F3F8": "%SURFACE3%",
    "#F3F5F8": "%SURFACE3%",
    # 描边分层
    "#E5E8EF": "%LINE%",        # 卡片 / 分隔线
    "#ECF0F5": "%LINE_SOFT%",   # 卡片内部细线
    "#ECEFF3": "%GRID_SOFT%",
    "#EFF2F6": "%GRID%",
    "#EEF1F5": "%GRID%",
    "#D9DEE7": "%LINE2%",       # 输入框描边
    "#D5DBE5": "%LINE3%",       # 悬停描边
    "#B8C1CE": "%LINE3%",       # 悬停描边 / 拖放虚线
    "#C4CBD6": "%LINE3%",
    "#E2E6ED": "%TRACK%",       # 滑条凹槽
    "#E7ECF3": "%TRACK%",
    # 文字分层
    "#1F2329": "%TEXT%",
    "#2A3441": "%TEXT%",
    "#3A4553": "%TEXT2%",
    "#3A4450": "%TEXT2%",
    "#4A5260": "%TEXT2%",
    "#4A5563": "%TEXT2%",
    "#4C4331": "%TEXT2%",
    "#5F6B79": "%TEXT2%",
    "#8A93A0": "%TEXT3%",
    "#AAB2BD": "%TEXT_DISABLED%",
    "#D9A6A2": "%TEXT_DISABLED%",
    # 语义色
    "#1E7A4C": "%OK%",
    "#126C42": "%OK%",
    "#23915C": "%OK_HOVER%",
    "#A9DEC0": "%OK_DISABLED%",
    "#A9D6BC": "%OK_DISABLED%",
    "#E8F7EE": "%OK_BG%",
    "#F0F8F3": "%OK_BG%",
    "#8F5C06": "%WARN%",
    "#C58A00": "%WARN_STRONG%",
    "#FEF4E4": "%WARN_BG%",
    "#EBCB8E": "%WARN_BORDER%",
    "#C22218": "%DANGER%",
    "#B3241A": "%DANGER%",
    "#E5484D": "%DANGER_SOLID%",
    "#EC6A6E": "%DANGER_HOVER%",
    "#C7353A": "%DANGER_PRESSED%",
    "#EBB4B6": "%DANGER_DISABLED%",
    "#F5C2BD": "%DANGER_BORDER%",
    "#FDECEA": "%DANGER_BG%",
    "#FBEBEA": "%DANGER_BG%",
    "#F6DEDD": "%DANGER_BG%",
    "#FBF2F2": "%DANGER_BG%",
    "#F7FAFF": "%ACCENT_TINT%",
}

# 旧 rgba 字面量 → 令牌（整串精确匹配）
RGBA_MAP = {
    "rgba(255, 255, 255, 0.94)": "%OVERLAY%",
    "rgba(255, 255, 255, 0.85)": "%ON_ACCENT_85%",
    "rgba(120, 132, 148, .45)": "%SCROLL_HANDLE%",
    "rgba(120, 132, 148, .70)": "%SCROLL_HANDLE_HOVER%",
    "rgba(31, 35, 41, 0.25)": "%ACCENT_CHIP_HOVER%",
    "rgba(255, 193, 7, 0.10)": "%WARN_BG%",
    "rgba(197, 138, 0, 0.26)": "%WARN_BORDER%",
}

# 圆角：旧档位 → 产品风档位。只在 border-radius 上生效，不动别的数值。
RADIUS_MAP = {
    "border-radius: 7px": "border-radius: %R_SM%",
    "border-radius: 8px": "border-radius: %R_CTRL%",
    "border-radius: 10px": "border-radius: %R_CARD%",
    "border-radius: 12px": "border-radius: %R_DLG%",
    "border-radius: 0": "border-radius: 0",
}

HEADER = """/* ============================================================================
   KunClient · 单一外观模板（app.qss）
   ----------------------------------------------------------------------------
   🔴 本文件是**唯一**的样式源：浅色 / 深色只差 ThemeManager 里的令牌值，
      不再各写一份。改样式只改这里；改配色只改 ThemeManager 的 kLight/kDark 表。

   令牌写法：%TOKEN%；由 ThemeManager::expandTokens() 在 apply() 时替换成当前
   主题的具体颜色。构造期不允许再出现写死的 hex —— 写死即深色主题下的浅色补丁。

   产品风规范（2026-11 重设计）：
     · 表面靠色阶分层：页面 %BG% → 卡片 %SURFACE% → 次级面 %SURFACE2% → 悬停 %SURFACE3%
     · 结构靠 1px 细线：%LINE%（卡片）/%LINE2%（输入框）/%LINE3%（悬停）/%LINE_SOFT%（卡内分隔）
     · 唯一强调色 %ACCENT% 只做四件事：当前项、主操作、进度、焦点环
     · 圆角三档：%R_SM%(8) 小控件 / %R_CTRL%(10) 控件 / %R_CARD%(16) 卡片 / %R_DLG%(20) 弹窗
     · 所有技术读数用 tabular-nums 等宽数字（由页面侧设置，QSS 无法指定）

   生成方式：本文件由 tools/gen-qss-tokens.py 从旧 light.qss 做色值令牌化得到，
   之后允许手工精修；再次跑脚本会覆盖，精修前请先确认脚本的映射表已同步。
   ============================================================================ */

"""


def main() -> int:
    check_only = "--check" in sys.argv
    text = SRC.read_text(encoding="utf-8")

    unmapped: dict[str, int] = {}
    for m in re.finditer(r"#[0-9A-Fa-f]{6}\b", text):
        if m.group(0).upper() not in HEX_MAP:
            unmapped[m.group(0)] = unmapped.get(m.group(0), 0) + 1

    if check_only:
        if unmapped:
            print("未映射的色值：")
            for k, v in sorted(unmapped.items()):
                print(f"  {k}  x{v}")
            return 1
        print("所有色值均已映射")
        return 0

    # 1) rgba 字面量（先做，避免被后面的 hex 规则碰到）
    for old, token in RGBA_MAP.items():
        text = text.replace(old, token)

    # 2) hex → 令牌
    def sub_hex(m: re.Match[str]) -> str:
        return HEX_MAP.get(m.group(0).upper(), m.group(0))

    text = re.sub(r"#[0-9A-Fa-f]{6}\b", sub_hex, text)

    # 3) 圆角提到产品风档位
    for old, new in RADIUS_MAP.items():
        text = text.replace(old, new)

    # 4) 去掉旧文件头（第一段注释），换成新头
    header_end = text.find("*/")
    if header_end > 0 and text.lstrip().startswith("/*"):
        text = text[header_end + 2:].lstrip("\n")

    OUT.write_text(HEADER + text, encoding="utf-8")

    if unmapped:
        print("⚠️ 以下色值未映射（保留原值，会在深色主题下变成浅色补丁）：")
        for k, v in sorted(unmapped.items()):
            print(f"  {k}  x{v}")
        return 2
    print(f"已生成 {OUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())