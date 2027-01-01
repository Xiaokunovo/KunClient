#!/usr/bin/env python3
"""把 platform-tools + 法务文件打成单文件 exe 用的「内嵌资源包」。

1.0.24 起 scrcpy 与 rootkit 不再内嵌（太大）：改为首次使用时由客户端从
云端按需下载（见 pack-cloud.py / cloud_assets.rs），exe 从 29.6 MB 降到约 13 MB。

用法: python pack-single.py <assets_dir> <out_bundle>
  assets_dir: 含 tools.zip 的目录
              （如 E:\\flashtool\\src\\rust2\\dist\\KunClient-Rust-1.0.0-beta-20261212-free-20261215\\bin\\assets）
  out_bundle: 输出的资源包（XZ 压缩的 KCB2 流，不是 ZIP）

压缩格式（与 embedded_bundle.rs 对齐）：
  XZ 流（x86 BCJ + LZMA2 preset 9）解压后是：
  magic "KCB2" | u32 条目数 | 重复( u16 路径长度 | UTF-8 路径 | u64 文件大小 | 文件内容 )

归档内路径（与 embedded_bundle.rs 的展开逻辑对齐：直接解到 cache 根）:
  platform-tools/adb.exe ...
  legal/LICENSE、legal/LICENSE-GPL-3.0.txt、legal/THIRD_PARTY-NOTICES*.txt、
  legal/THIRD_PARTY-NOTICES-RUST.md、legal/THIRD_PARTY-NOTICES-COPIED-CODE.md、legal/DISCLAIMER.md
  （GPLv3 第 4/6 条：二进制分发时随附许可证副本；scrcpy/rootkit 云端包各自带 LICENSE/NOTICE）
"""
import lzma
import os
import shutil
import struct
import sys
import tempfile
import zipfile

if len(sys.argv) < 3:
    sys.exit("用法: python pack-single.py <assets_dir> <out_bundle>")
assets_dir, out_zip = sys.argv[1], sys.argv[2]
stage = tempfile.mkdtemp(prefix="kc-beta-stage-")
try:
    pt = os.path.join(stage, "platform-tools")
    os.makedirs(pt)

    # tools.zip 是平铺的（adb.exe 在根）→ 直接解到 platform-tools/
    with zipfile.ZipFile(os.path.join(assets_dir, "tools.zip")) as z:
        z.extractall(pt)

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

    for need in (
        "platform-tools/adb.exe",
        "platform-tools/fastboot.exe",
        "legal/LICENSE",
        "legal/THIRD_PARTY-NOTICES.txt",
    ):
        if not os.path.isfile(os.path.join(stage, need)):
            sys.exit("缺少必需文件: " + need)

    files = []
    for sub in ("platform-tools", "legal"):
        for root, dirs, names in os.walk(os.path.join(stage, sub)):
            dirs.sort()
            for f in sorted(names):
                full = os.path.join(root, f)
                rel = os.path.relpath(full, stage).replace(os.sep, "/")
                files.append((rel, full))
    files.sort(key=lambda x: x[0])
    if len(files) > 0xFFFFFFFF:
        sys.exit("条目数量超出 KCB2 格式上限")

    # 整包 solid XZ（x86 BCJ + LZMA2 preset 9）。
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
