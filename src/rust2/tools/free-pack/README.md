# 免费壳方案：strip + UPX

适用于没有 VMProtect 授权时，对 Rust 产物做**免费压缩壳 + 去符号**。

## 能力边界（重要）

| 手段 | 作用 | 不能做 |
|---|---|---|
| `strip = "symbols"` | 去掉符号表，函数名/字段名不再直接可见 | 不影响运行时逻辑 |
| UPX 5.2.1 `--best` | PE 压缩壳，体积约减半，启动需先解压 | **不是加密、不是虚拟化、无反调试**，可被 `upx -d` 直接脱壳 |
| IExpress | 单文件自解压、双击无控制台 | 不是保护壳 |

真正的防逆向（虚拟化/变异/加密/反调试）仍需商业壳（VMProtect 等）。

## 环境

- UPX：`E:\msys64\ucrt64\bin\upx.exe`（或设 `UPX_BIN` 指向其它版本）
- 已验证：UPX 5.2.1 可压缩 MinGW 产物的 Rust PE，加壳后 GUI 与 CLI 均正常启动。

## 出包

```powershell
cd E:\flashtool\src\rust2
node tools/free-pack/package-with-upx.mjs
```

产出：
- `dist/KunClient-1.0.0-beta-UPX.exe`（单文件，双击无控制台）
- `dist/KunClient-Rust-1.0.0-beta-20261121-UPX.zip`
- `dist/KunClient-1.0.0-beta-exe-only-UPX.zip`
- `dist/KunClient-Rust-1.0.0-beta-20261121/bin/*.exe` 已被 UPX 版覆盖

## 验证脱壳

```powershell
E:\msys64\ucrt64\bin\upx.exe -d kun-ui.exe
```

能直接还原即说明这是压缩壳而非加密壳——这正是免费方案的边界。
