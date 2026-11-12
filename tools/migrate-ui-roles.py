#!/usr/bin/env python3
"""产品风重设计的机械迁移：把页面/对话框里的旧 objectName 与页面留白升级一档。

为什么用脚本而不是手改：20 个页面 + 17 个对话框里有 71 处按钮 objectName、
19 处页面外边距，全是同一套旧名字。手改一遍既慢又容易漏，而漏掉的那一页
会继续用旧按钮外观（白底方角），和新页面并排就露馅。

做三件事：
  1. 按钮 objectName 换成新角色名（btnPrimary / btnSecondary / btnGhost /
     btnDangerSolid）—— 新名字在 app.qss 里有明确的四角色规范；
  2. 页面外边距 20/16/20/16 → 28/24/28/16（产品风：更宽的页边距 + 更松的顶部）；
  3. 打印未能自动处理的旧名字，人工复核。

用法：
  python tools/migrate-ui-roles.py --check   # 只报告
  python tools/migrate-ui-roles.py           # 就地改写
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGET_DIRS = [ROOT / "src" / "cpp" / "ui" / "pages", ROOT / "src" / "cpp" / "ui" / "dialogs"]

# 旧 objectName → 新角色。键是「在 setObjectName 里出现的字面量」。
ROLE_MAP = {
    "primaryButton": "btnPrimary",
    "secondaryButton": "btnSecondary",
    "dangerButton": "btnDangerSolid",
    "linkButton": "btnGhost",
    "quickLink": "btnSecondary",
    "glassBtnPrimary": "btnPrimary",
    "glassBtnGhost": "btnSecondary",
    "glassBtnDanger": "btnDangerSolid",
}

MARGIN_MAP = {
    "setContentsMargins(20, 16, 20, 16)": "setContentsMargins(28, 24, 28, 16)",
}

# 这些 objectName 有测试按名字断言，绝不能改。
PROTECTED = {"msgButton", "loginAction", "accentChip"}

DRY = "--check" in sys.argv


def migrate_file(path: Path) -> tuple[int, list[str]]:
    text = path.read_text(encoding="utf-8")
    original = text
    changes = 0
    missed: list[str] = []

    for old, new in ROLE_MAP.items():
        pattern = re.compile(r'(setObjectName\(QStringLiteral\(")' + re.escape(old) + r'("\)\))')
        text, n = pattern.subn(r"\g<1>" + new + r"\g<2>", text)
        changes += n

    for old, new in MARGIN_MAP.items():
        n = text.count(old)
        text = text.replace(old, new)
        changes += n

    # 报告仍然存在、但不在映射表里的按钮 objectName（提醒人工判断）。
    for m in re.finditer(r'setObjectName\(QStringLiteral\("([A-Za-z]+Button)"\)\)', text):
        name = m.group(1)
        if name not in PROTECTED and name not in ROLE_MAP.values():
            missed.append(name)

    if changes and not DRY:
        path.write_text(text, encoding="utf-8")
    if text != original and DRY:
        pass
    return changes, missed


def main() -> int:
    total = 0
    all_missed: dict[str, list[str]] = {}
    for d in TARGET_DIRS:
        for path in sorted(d.glob("*.cpp")):
            changes, missed = migrate_file(path)
            if changes:
                print(f"{path.name:<34} {changes:2d} 处")
                total += changes
            for name in set(missed):
                all_missed.setdefault(name, []).append(path.name)

    print(f"\n合计 {total} 处{'（dry-run，未写盘）' if DRY else '已写盘'}")
    if all_missed:
        print("\n未映射的按钮名（需人工判断是否换角色）：")
        for name, files in sorted(all_missed.items()):
            print(f"  {name}: {', '.join(files)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())