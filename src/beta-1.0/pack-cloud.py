#!/usr/bin/env python3
"""把「可选运行时资源」打成云端按需下载的 KCB2 XZ 包。

1.0.24 起单文件 exe 只内嵌 platform-tools + legal（约 3.4 MB），
scrcpy（投屏）与 rootkit（一键 ROOT 修补工具）改为首次使用时从
https://kunawa.cn/assets/root/ 下载并校验固定 SHA-256 后展开到缓存目录。

用法:
  python pack-cloud.py rootkit <rootkit_dir> <out_file>
  python pack-cloud.py scrcpy  <assets_dir>  <out_file>
  python pack-cloud.py tools   <assets_dir>  <out_file>
      assets_dir: 含 scrcpy.zip / tools.zip 的目录（脚本会剥掉 zip 里的顶层目录）

1.0.25 起 platform-tools（adb / fastboot）也不再内嵌，改由首次登录后自动云端下载；
exe 内只保留 legal/ 许可文本（约 30 KB）。

格式与 embedded_bundle.rs / pack-single.py 相同：
  XZ(BCJ x86 + LZMA2 preset 9) -> "KCB2" | u32 条目数 |
  重复( u16 路径长度 | UTF-8 相对路径 | u64 文件大小 | 文件内容 )
  条目路径相对资源根目录（如 rootkit/ 直接是 magiskboot.exe，scrcpy/ 直接是 scrcpy.exe），
  客户端解到暂存目录后整体换入 cache/rootkit 或 cache/scrcpy。
"""
import lzma
import os
import shutil
import struct
import sys
import tempfile
import zipfile


def pack_entries(files, out_path):
    files.sort(key=lambda x: x[0])
    if len(files) > 0xFFFFFFFF:
        sys.exit("条目数量超出 KCB2 格式上限")
    filters = [{"id": lzma.FILTER_X86}, {"id": lzma.FILTER_LZMA2, "preset": 9}]
    comp = lzma.LZMACompressor(format=lzma.FORMAT_XZ, filters=filters)
    with open(out_path, "wb") as out:
        out.write(comp.compress(b"KCB2" + struct.pack("<I", len(files))))
        for rel, full in files:
            rb = rel.encode("utf-8")
            if len(rb) == 0 or len(rb) > 0xFFFF:
                sys.exit("资源路径长度非法: " + rel)
            size = os.path.getsize(full)
            out.write(comp.compress(struct.pack("<H", len(rb)) + rb + struct.pack("<Q", size)))
            with open(full, "rb") as fp:
                while True:
                    chunk = fp.read(1 << 20)
                    if not chunk:
                        break
                    out.write(comp.compress(chunk))
        out.write(comp.flush())
    print("entries=%d size=%d" % (len(files), os.path.getsize(out_path)))


def collect_dir(base, files):
    base = os.path.abspath(base)
    for root, dirs, names in os.walk(base):
        dirs.sort()
        for f in sorted(names):
            full = os.path.join(root, f)
            rel = os.path.relpath(full, base).replace(os.sep, "/")
            files.append((rel, full))


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    kind, src, out = sys.argv[1], sys.argv[2], sys.argv[3]
    stage = tempfile.mkdtemp(prefix="kc-cloud-stage-")
    try:
        files = []
        if kind == "rootkit":
            if not os.path.isdir(src):
                sys.exit("缺少 rootkit 目录: " + src)
            collect_dir(src, files)
            needed = [
                "magiskboot.exe", "ksud.exe", "kptools.exe", "kpimg",
                "folkpatch/kpimg",
                "magisk/arm64-v8a/magiskinit",
                "magisk-alpha/arm64-v8a/magiskinit",
                "kernelsu-next/arm64-v8a/ksuinit",
                "sukisu/arm64-v8a/ksuinit",
                "sukisu/arm64-v8a/android17-6.18-kg5_kernelsu.ko",
                "sukisu/arm64-v8a/android17-6.18-kg6_kernelsu.ko",
            ]
            have = {rel for rel, _ in files}
            for need in needed:
                if need not in have:
                    sys.exit("rootkit 缺少必需文件: " + need)
        elif kind == "tools":
            zip_path = os.path.join(src, "tools.zip")
            if not os.path.isfile(zip_path):
                sys.exit("缺少 tools.zip: " + zip_path)
            flat = os.path.join(stage, "tools")
            with zipfile.ZipFile(zip_path) as z:
                z.extractall(flat)
            collect_dir(flat, files)
            have = {rel for rel, _ in files}
            for need in ("adb.exe", "fastboot.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll"):
                if need not in have:
                    sys.exit("tools.zip 中找不到 " + need)
        elif kind == "scrcpy":
            zip_path = os.path.join(src, "scrcpy.zip")
            if not os.path.isfile(zip_path):
                sys.exit("缺少 scrcpy.zip: " + zip_path)
            tmp_sc = os.path.join(stage, "_sc_tmp")
            with zipfile.ZipFile(zip_path) as z:
                z.extractall(tmp_sc)
            inner = [d for d in os.listdir(tmp_sc) if os.path.isdir(os.path.join(tmp_sc, d))]
            root = os.path.join(tmp_sc, inner[0]) if len(inner) == 1 else tmp_sc
            flat = os.path.join(stage, "scrcpy")
            shutil.copytree(root, flat)
            collect_dir(flat, files)
            if not any(rel == "scrcpy.exe" for rel, _ in files):
                sys.exit("scrcpy.zip 中找不到 scrcpy.exe")
        else:
            sys.exit("未知类型: " + kind + "（只支持 rootkit / scrcpy / tools）")
        pack_entries(files, out)
    finally:
        shutil.rmtree(stage, ignore_errors=True)


if __name__ == "__main__":
    main()
