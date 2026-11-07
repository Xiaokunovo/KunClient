"""对比度体检：直接解析 assets/tokens.css，把深浅两套令牌两两算 WCAG 对比度。

用法：
    python tools/contrast.py            # 只报不达标的
    python tools/contrast.py --all      # 打全表
    python tools/contrast.py --tiers    # 只看四级灰在面板上的对比度（检查层级间距）

判定阈值（本套设计里 text-3/text-4 全是 10px 小字，按小字从严）：
    文字四级 + 四个状态色，压在任何表面上都要求 >= 4.5:1
"""
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
TOKENS = os.path.join(os.path.dirname(HERE), "assets", "tokens.css")

SURFACES = ["bg", "rail", "surface", "surface-2", "surface-3"]
# --track 是凹槽色（进度条/滑条/分段底），上面只放 text-3 级别的分段文字，
# 不放 10px 注脚，所以不参与"四级灰压所有表面"的判定；单独在 --tiers 里看。
TEXTS = ["text", "text-2", "text-3", "text-4"]
STATUS = ["accent", "ok", "warn", "danger"]


def srgb(c):
    c = c / 255.0
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def lum(rgb):
    r, g, b = (srgb(v) for v in rgb[:3])
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def contrast(fg, bg):
    l1, l2 = lum(fg), lum(bg)
    hi, lo = max(l1, l2), min(l1, l2)
    return (hi + 0.05) / (lo + 0.05)


def parse_tokens():
    """从 tokens.css 抽出 html[data-theme=...] 两个块里的十六进制颜色。"""
    src = open(TOKENS, encoding="utf-8").read()
    out = {}
    for theme in ("dark", "light"):
        m = re.search(r'html\[data-theme="%s"\]\s*\{(.*?)\}' % theme, src, re.S)
        if not m:
            raise SystemExit(f"tokens.css 里找不到 {theme} 主题块")
        out[theme] = {n: v for n, v in
                      re.findall(r"--([\w-]+):\s*(#[0-9A-Fa-f]{6})", m.group(1))}
    return out


def hex2rgb(h):
    h = h.lstrip("#")
    return tuple(int(h[i:i + 2], 16) for i in (0, 2, 4))


def main():
    show_all = "--all" in sys.argv
    tiers_only = "--tiers" in sys.argv
    data = parse_tokens()

    if tiers_only:
        for theme, t in data.items():
            print(f"== {theme}：四级灰（压在 --surface 上）==")
            prev = None
            for name in TEXTS:
                if name not in t:
                    continue
                c = contrast(hex2rgb(t[name]), hex2rgb(t["surface"]))
                delta = f"   比上一级 {prev / c:.2f}x" if prev else ""
                print(f"  {name:8s} {t[name]}  {c:5.2f}:1{delta}")
                prev = c
            print()
        return

    fails = 0
    for theme, t in data.items():
        print(f"\n=== {theme} ===")
        for surface in SURFACES:
            if surface not in t:
                continue
            bg = hex2rgb(t[surface])
            row = []
            for name in TEXTS + STATUS:
                if name not in t:
                    continue
                c = contrast(hex2rgb(t[name]), bg)
                bad = c < 4.5
                fails += 1 if bad else 0
                if show_all or bad:
                    row.append(f"{name}={c:.2f}{'!' if bad else ''}")
            if row:
                print(f"  on --{surface:10s} " + "  ".join(row))

    print(f"\n低于 4.5:1 的组合：{fails} 处" +
          ("（0 = 全部达标）" if fails == 0 else "  ← 需要处理"))

    # 凹槽上只有分段控件的未选中文字（text-3），单独报一下
    print("\n-- 凹槽（--track）上的分段文字 --")
    for theme, t in data.items():
        if "track" not in t or "text-3" not in t:
            continue
        c = contrast(hex2rgb(t["text-3"]), hex2rgb(t["track"]))
        print(f"  {theme:5s} text-3 on track = {c:.2f}:1" +
              ("  OK" if c >= 4.5 else "  ← 偏低"))


if __name__ == "__main__":
    main()
