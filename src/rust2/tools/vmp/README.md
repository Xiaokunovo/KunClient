# KunClient Rust 版：VMProtect 加壳 / 混淆 / 压缩

> 本目录是 **Rust 产物**（`src/rust2/`）的 VMP 集成，与仓库原有 `tools/vmp/`（C++ 版）互不影响。
> 本仓库**不内置、不提供**任何 VMProtect 安装包、破解或授权绕过。

## 现状

- 本机**未安装** VMProtect：无 `VMProtect_Con.exe`、无合法授权、`tools/vmp/` 下无 `KunClient.vmp` 工程。
- 因此当前**无法真正加壳**。脚本全部已备好，安装合法 VMProtect 后按下面步骤操作即可。

## 一次性配置

1. 安装【合法授权】的 VMProtect（必须含 `VMProtect_Con.exe` 控制台）。
2. 先把 release 产物复制出来（脚本会做，也可手动）：
   ```
   E:\flashtool\src\rust2\target\vmp-input\kun-ui.exe
   ```
3. VMProtect GUI 打开上面这个 `kun-ui.exe`，配置：
   - **Options → Mode**：`Virtualization`（或 `Mutation + Virtualization` 强度更高）
   - **Miscellaneous**：勾 `Compress output file`；可填 Watermark（如 `1.0.0-beta`）
   - **Settings**：填入你的合法 License
   - **Input file**：`E:\flashtool\src\rust2\target\vmp-input\kun-ui.exe`
   - **Output file**：`E:\flashtool\src\rust2\target\vmp-output\kun-ui.exe`
4. `File → Save Project As` → 保存为：
   ```
   E:\flashtool\src\rust2\tools\vmp\KunClient.vmp
   ```
5. 把 `VMProtect_Con.exe` 复制到 `src/rust2/tools/vmp/`，或设置环境变量 `VMP_BIN` 指向安装目录里的那个文件。

## 出包

```powershell
cd E:\flashtool\src\rust2
node tools/vmp/package-with-vmp.mjs
```

产出：
- `dist/KunClient-1.0.0-beta-VMP.exe`（IExpress 静默自解压，双击无控制台）
- `dist/KunClient-Rust-1.0.0-beta-20261121/bin/kun-ui.exe` 已被保护版覆盖
- 受保护原始 exe：`target/vmp-output/kun-ui.exe`

若需同时更新两个 zip：

```powershell
cd E:\flashtool\src\rust2\dist
Compress-Archive -Path .\KunClient-Rust-1.0.0-beta-20261121 -DestinationPath .\KunClient-Rust-1.0.0-beta-20261121-VMP.zip -CompressionLevel Optimal
```

## 契约（fail closed）

| 条件 | 行为 |
|---|---|
| `VMProtect_Con.exe` 或 `KunClient.vmp` 缺失 | **报错退出**，不产出未保护包 |
| VMProtect 非零退出 | **构建中止** |
| 未生成 `target/vmp-output/kun-ui.exe` | **报错退出** |

## 注意

- VMProtect 虚拟化可能与 Qt/Slint 的运行时异常处理有兼容问题。若加壳后无法启动，先用 `Mutation` 模式或降低虚拟化强度，再用 GUI 单独验证受保护 exe 能否启动。
- 保护后的 exe 体积与启动时间会增加，属于正常现象。
- 仅使用合法授权；破解/授权绕过不在本仓库范围内。
