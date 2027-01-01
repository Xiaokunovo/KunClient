#!/usr/bin/env python3
"""把 platform-tools + scrcpy + 一键 ROOT 修补工具打成单文件 exe 用的「随包资源包」。

用法: python pack-single.py <assets_dir> <out_bundle> [rootkit_dir]
  assets_dir: 含 tools.zip / scrcpy.zip 的目录
              （如 E:\\flashtool\\src\\rust2\\dist\\KunClient-Rust-1.0.0-beta-20261212-free-20261215\\bin\\assets）
  out_bundle: 输出的资源包（XZ 压缩的 KCB2 流，不再是 ZIP）
  rootkit_dir: 含 magiskboot.exe / ksud.exe / kptools.exe 等的一键 ROOT 工具目录
               （参数省略时取本脚本同级的 rootkit/ 目录）

压缩格式（与 embedded_bundle.rs 对齐）：
  XZ 流（x86 BCJ + LZMA2 preset 9）解压后是：
  magic "KCB2" | u32 条目数 | 重复( u16 路径长度 | UTF-8 路径 | u64 文件大小 | 文件内容 )
  用整包 LZMA2 solid 压缩替代逐文件 deflate，体积从约 28 MB 降到约 20 MB。

归档内路径（与 embedded_bundle.rs 的展开逻辑对齐：直接解到 cache 根）:
  platform-tools/adb.exe ...
  scrcpy/scrcpy.exe ...
  rootkit/magiskboot.exe ...
  rootkit/ksud.exe ...
  rootkit/kptools.exe ...
  rootkit/kpimg ...
  rootkit/magisk/<abi>/magiskinit|magisk|init-ld
  legal/LICENSE、legal/LICENSE-GPL-3.0.txt、legal/THIRD_PARTY-NOTICES*.txt、
  legal/THIRD_PARTY-NOTICES-RUST.md、legal/THIRD_PARTY-NOTICES-COPIED-CODE.md、legal/DISCLAIMER.md
  （GPLv3 第 4/6 条：二进制分发时随附许可证副本）
"""
import lzma
import os
import shutil
import struct
import sys
import tempfile
import zipfile

assets_dir, out_zip = sys.argv[1], sys.argv[2]
rootkit_dir = sys.argv[3] if len(sys.argv) > 3 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "rootkit")
stage = tempfile.mkdtemp(prefix="kc-beta-stage-")
try:
    pt = os.path.join(stage, "platform-tools")
    sc = os.path.join(stage, "scrcpy")
    rk = os.path.join(stage, "rootkit")
    os.makedirs(pt)
    os.makedirs(sc)
    os.makedirs(rk)

    # tools.zip 是平铺的（adb.exe 在根）→ 直接解到 platform-tools/
    with zipfile.ZipFile(os.path.join(assets_dir, "tools.zip")) as z:
        z.extractall(pt)
    # scrcpy.zip 带一层目录（scrcpy-win64-v4.1/）→ 解到临时目录后摊平进 scrcpy/
    tmp_sc = os.path.join(stage, "_sc_tmp")
    with zipfile.ZipFile(os.path.join(assets_dir, "scrcpy.zip")) as z:
        z.extractall(tmp_sc)
    inner = [d for d in os.listdir(tmp_sc) if os.path.isdir(os.path.join(tmp_sc, d))]
    src = os.path.join(tmp_sc, inner[0]) if len(inner) == 1 else tmp_sc
    for name in os.listdir(src):
        s = os.path.join(src, name)
        d = os.path.join(sc, name)
        if os.path.isdir(s):
            shutil.move(s, d)
        else:
            shutil.move(s, d)

    lg = os.path.join(stage, "legal")
    os.makedirs(lg)
    # GPLv3 履约：把许可证与第三方声明随资源包一起分发（解到 cache/legal/）
    script_dir = os.path.dirname(os.path.abspath(__file__))
    repo_root = os.path.abspath(os.path.join(script_dir, "..", ".."))
    legal_files = [
        (os.path.join(repo_root, "LICENSE"), "LICENSE"),
        (os.path.join(repo_root, "LICENSE-NOTICE.md"), "LICENSE-NOTICE.md"),
        (os.path.join(repo_root, "LICENSE-GPL-3.0.txt"), "LICENSE-GPL-3.0.txt"),
        (os.path.join(repo_root, "THIRD_PARTY-NOTICES.txt"), "THIRD_PARTY-NOTICES.txt"),
        (os.path.join(repo_root, "THIRD_PARTY-NOTICES-GPL-3.0.txt"), "THIRD_PARTY-NOTICES-GPL-3.0.txt"),
        (os.path.join(repo_root, "THIRD_PARTY-NOTICES-LGPL-3.0.txt"), "THIRD_PARTY-NOTICES-LGPL-3.0.txt"),
        (os.path.join(repo_root, "DISCLAIMER.md"), "DISCLAIMER.md"),
        (os.path.join(script_dir, "THIRD_PARTY-NOTICES-RUST.md"), "THIRD_PARTY-NOTICES-RUST.md"),
        (os.path.join(script_dir, "THIRD_PARTY-NOTICES-COPIED-CODE.md"), "THIRD_PARTY-NOTICES-COPIED-CODE.md"),
    ]
    for src_path, name in legal_files:
        if os.path.isfile(src_path):
            shutil.copy2(src_path, os.path.join(lg, name))
        else:
            print("warn: 缺少法务文件（已跳过）: " + src_path)

    # 一键 ROOT 工具整目录复制（保持 magisk/<abi>/... 层级）
    if not os.path.isdir(rootkit_dir):
        sys.exit("缺少 rootkit 目录: " + rootkit_dir)
    for root, _dirs, files in os.walk(rootkit_dir):
        rel = os.path.relpath(root, rootkit_dir)
        target_dir = rk if rel == "." else os.path.join(rk, rel)
        os.makedirs(target_dir, exist_ok=True)
        for f in files:
            shutil.copy2(os.path.join(root, f), os.path.join(target_dir, f))

    for need in (
        "platform-tools/adb.exe",
        "scrcpy/scrcpy.exe",
        "rootkit/magiskboot.exe",
        "rootkit/ksud.exe",
        "rootkit/kptools.exe",
        "rootkit/kpimg",
        "rootkit/magisk/arm64-v8a/magiskinit",
        "rootkit/magisk-alpha/arm64-v8a/magiskinit",
        "rootkit/kernelsu-next/arm64-v8a/ksuinit",
        "rootkit/sukisu/arm64-v8a/ksuinit",
        "rootkit/sukisu/arm64-v8a/android17-6.18-kg5_kernelsu.ko",
        "rootkit/sukisu/arm64-v8a/android17-6.18-kg6_kernelsu.ko",
    ):
        if not os.path.isfile(os.path.join(stage, need)):
            sys.exit("缺少必需文件: " + need)

    files = []
    for sub in ("platform-tools", "scrcpy", "rootkit", "legal"):
        for root, dirs, names in os.walk(os.path.join(stage, sub)):
            dirs.sort()
            for f in sorted(names):
                full = os.path.join(root, f)
                rel = os.path.relpath(full, stage).replace(os.sep, "/")
                files.append((rel, full))
    files.sort(key=lambda x: x[0])
    if len(files) > 0xFFFFFFFF:
        sys.exit("条目数量超出 KCB2 格式上限")

    # 整包 solid XZ（x86 BCJ + LZMA2 preset 9）：比逐文件 ZIP deflate 小约 8 MB。
    filters = [{"id": lzma.FILTER_X86}, {"id": lzma.FILTER_LZMA2, "preset": 9}]
    comp = lzma.LZMACompressor(format=lzma.FORMAT_XZ, filters=filters)
    with open(out_zip, "wb") as out:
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
    print("entries=%d size=%d" % (len(files), os.path.getsize(out_zip)))
finally:
    shutil.rmtree(stage, ignore_errors=True)