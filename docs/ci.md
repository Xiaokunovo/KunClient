# CI 说明

KunClient 的提交闸门与发版闸门。Windows 上构建与测试，全部命令可本地复现。

## 两个入口

| 入口 | 用途 | 在哪里跑 |
|---|---|---|
| `.github/workflows/ci.yml` | 每次 push / PR / tag 自动执行：构建、测试、一致性闸门 | GitHub Actions（需要网络连 GitHub 时；当前仓库 gitee 为主，workflow 也可以直接复制到任意 CI） |
| `tools/ci-local.sh` | 与 workflow **同一套命令**的本地一键版本 | Windows + MSYS2（`E:\msys64\usr\bin\bash.exe tools/ci-local.sh`） |

## 闸门内容

1. **完整构建**：`cmake --preset mingw64-release` + `cmake --build --preset release`。
2. **全量单测**：`ctest --preset release-tests --output-on-failure`（当前 39 个，必须全绿）。
3. **一致性闸门（只读、不访问网络）**：
   - `node tools/release-check.js` —— 版本三处（`version.h` / `CMakeLists.txt` / `resources/app.rc`）一致、官网 FALLBACK_VERSION 与发版一致、弹窗文案存在且无内部词；
   - `node tools/release-popup.js <ver>` —— §6 硬规范（标签集合 / 顺序 / 30 字 / 20 行 / 内部词 / 三处逐字一致）。
4. **产物闸门**（仅发版 tag 触发）：`node tools/release-check.js --artifacts`。

## 迁移期行为（诚实的说明）

- 本仓库以 gitee 为发版主干；GitHub workflow 是「将来能用时原样生效」的模板。
  gitee 没有免费的等价 Actions，所以 CI 现在的验收基准是 `tools/ci-local.sh`，
  发版前**必须**在发版机上跑一遍并贴出「39/39 passed」。
- CI **不跑**设备相关的 MTK-真机验证、签名私钥相关操作与服务端改库——那些只允许
  按 [../release-process.md](release-process.md) 的顺序在发版机上人工执行。

## 失败处理

- 测试红 → 不允许 merge / tag。
- `release-check.js` 红 → 说明版本号不一致，**先修版本号再构建**——顺序反了等于在发布旧版本。
- `release-popup.js` 红 → 弹窗文案超长/内部词/三处不一致；按输出逐项改，全绿才发版。
