#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""从「小洺 ROM 下载器」的反编译源码 MainForm.cs 里抽出欧加系官 ROM 直链目录。

用法：python extract-oplus-rom-catalog.py <MainForm.cs> <输出.json>

输出结构：
{
  "source": "...",
  "device_count": 318,
  "link_count": 4050,
  "devices": [
    { "device": "一加 Ace 2 Pro",
      "versions": [ { "name": "15.0.0.850(CN01) · 稳定版", "url": "https://..." }, ... ] }
  ]
}
"""
import json
import re
import sys
from pathlib import Path

DEVICE_RE = re.compile(r'DeviceName\s*=\s*"(.*?)"')
# 条目可能独占一行，也可能内联在 `Versions = new Dictionary<...> { { "名", "url" } }` 一行里
ENTRY_RE = re.compile(r'\{\s*"([^"]*)"\s*,\s*"(https?://[^"]+)"\s*\}')


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 64
    src = Path(sys.argv[1])
    dst = Path(sys.argv[2])
    lines = src.read_text(encoding="utf-8").splitlines()

    start = next((i for i, l in enumerate(lines) if "GetROMData()" in l), None)
    if start is None:
        print("找不到 GetROMData()")
        return 1

    devices = []
    current = None
    for line in lines[start:]:
        m = DEVICE_RE.search(line)
        if m:
            current = {"device": m.group(1), "versions": []}
            devices.append(current)
            continue
        if current is not None:
            for e in ENTRY_RE.finditer(line):
                current["versions"].append({"name": e.group(1), "url": e.group(2)})
        if line.strip() == "return list;":
            break

    link_count = sum(len(d["versions"]) for d in devices)
    doc = {
        "source": "xiaom op rom（小洺 ROM 下载器）MainForm.GetROMData()，2025 年快照，直链来自 allawnofs CDN，可能有时效",
        "device_count": len(devices),
        "link_count": link_count,
        "devices": devices,
    }
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_text(json.dumps(doc, ensure_ascii=False, indent=1), encoding="utf-8")
    print(f"devices={len(devices)} links={link_count} -> {dst}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
