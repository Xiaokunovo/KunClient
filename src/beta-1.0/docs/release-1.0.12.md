# KunClient 1.0.12 发布说明

发布日期：2026-12-27
范围：字体发粗 / 辅助文字发白修复、ROM 工具箱紧凑弹窗、回读分区取消 256 MiB 上限、官网控制台客户端日志多选批量删除。Client 候选包尚未上传线上；官网 Node 服务与控制台已单独部署。

## 修复

### 字体恢复正常字重，辅助文字不再淡成白色
- 根因是 1.0.11 启用的 femtovg 全局字形加粗补丁：它在 swash 光栅化阶段给常规字重额外加粗 0.32px、粗体加粗 0.10px，导致整页 400 字重也像粗体、笔画发糊。
- 撤销 `third_party/femtovg/src/text.rs` 的 embolden 改动并移除 Cargo 路径补丁，恢复 crates.io 官方 femtovg 0.28.0；所有文字重新使用设计好的 400 / 500 / 600 / 700 字重，不再一刀切加粗。
- 浅色主题的次要文字 `text-muted` / `text-faint` 从低透明度叠色改为显式实色（`#43505F` / `#5A6572`），深色主题同步改为 `#C1CBD8` / `#A7B3C4`。暖纸底与卡片底上的辅助文字对比度均达到 4.5:1 以上，不再出现“小字像白色、看不清”的情况。
- 界面字体选择保留原有能力，不强制覆盖用户的字体偏好。

### ROM 工具箱改为紧凑弹窗
- 旧的整页 `pages/RomToolsPage.slint` 替换为独立覆盖层 `ui/RomToolsDialog.slint`，不再切走当前页面；工作台「ROM功能」和安卓工具箱卡片都直接在当前页上方弹出，遮罩 / 右上角 × / 底部「关闭」均可关闭。
- 默认弹窗 **620 × 456**，展开高级选项时自适应增高到 **512**；两个常用能力用页签切换：
  - **Meta Super 合成**：只需要先选 ROM 根目录，主操作是「扫描配置 / 预检计划 / 生成 super.img」；`--def` 配置文件、`--out` 输出路径折叠进「高级选项」，默认不占地方。
  - **OFP 解包**：只保留 OFP 文件、输出目录、「查看条目 / 开始解包」。
- 运行状态与可滚动原始输出合并为一个紧凑结果区；底部保留「Payload 提取」「Super 合并 / 安卓工具箱」入口。
- 真实命令接线与安全边界不变：只读原镜像、默认写 `ROM_OUT\super.img` 且不覆盖已有输出；`--yes` 的生成仍由 Rust 后台线程执行，不阻塞 UI；范围提示（不含 IMEI 改写等修补）保留在副标题。

### 回读分区：上限改为没有上限，流式写盘不占内存
- 根因：Firehose `read_to_byte_array` 把整个分区放进内存并限制 256 MiB（1 Mi 扇区 + 总字节两道门槛），所以回读 `hybridswap`（1.00 GB）在读完前就报「读取目标过大」。
- 新增 `FirehoseClient::read_to_writer`：保留同一套 RAW 协议与 1 MiB 分片节奏，每片直接交给 writer，内存只占一块 1 MiB 协议缓冲；**没有分区大小上限**，只受 u64 寻址和磁盘空间限制。
- CLI 的 `edl read`（UI「读分区」/回读选定分区）、`edl ro`（物理回读）、`edl baseband-backup` 备份、`edl sens-read` 全部改走无上限流式落盘；先写同目录 `.part` 临时文件，完成 `flush + sync_all` 后替换目标，失败/取消/磁盘写满会清理临时文件，避免半截备份冒充成功。
- 内存版 `read_to_byte_array` 仅保留给 GPT / 单扇区校验等小块读取（256 MiB 内存保护仍在，不服务完整分区备份）。预刷机备份计划的默认大小上限也从 256 MiB 改为 0=不设上限（显式正数阈值仍作为兼容参数）。

### 官网控制台：上传日志支持自由多选与批量删除（仅开发者）
- 服务端（线上 Node `_archive/server/server.js` + Rust `kun-server` 镜像）新增 `POST /api/v2/admin/client-logs/batch-delete`，JSON `{ "ids": [1,2,...] }`，仅 `developer` 权限可用；逐条同时删磁盘日志文件和 `client_logs` 记录，不存在的 id 幂等跳过并返回 missingIds，一次最多 500 条，响应包含 deletedIds / deletedCount / missingIds。
- 官网控制台（`/console/` 安全页）客户端日志卡片新增每行复选框、全选当前列表（支持半选态）、已选数量与「删除所选（N）」按钮；批量删除前弹确认框说明份数和不可恢复，删除后刷新列表；单条查看/下载/删除保留，列表单次加载上限提到 500。
- 仅开发者能看到日志列表及操作（沿用服务端 `RequireDeveloper` / `developerMiddleware`，不靠前端隐藏按钮）。

### 小米 855 读取分区表：免授权引导修复 + 兼容签名逐个尝试
- 真机反馈（Xiaomi SM8150 / 855）：选「小米免授权引导 · 855」后仍报「设备要求授权」。排查发现云端引导库里这条 855 引导**本身就是带认证门的 loader**（二进制里含 `Only nop and sig tag can be recevied before authentication`），与「免授权」名不符。
- 已把 `小米免授权引导/855`、`855方案2`、`865`、`865方案2`、`865方案3`、`665` 全部换成**真正无认证门**的通用免授权 programmer（二进制不含认证门字符串）；原需签名引导保留为 `855（需签名）`、`855（需签名）方案2`、`865（需签名）`、`665（需签名）`，需要自定义签名的用户仍可使用。条目名全部无点号，避免索引把 `.方案2` 当扩展名剥掉后出现重复标签。该修复在**服务端立即生效**（目录即清单，无需改库/重启），1.0.11 客户端重新点「读取分区表」即可用新引导。
- 客户端 `authenticate_xiaomi_builtin` 改为**逐个尝试全部 5 个内置签名**（认证门只接受 nop/sig，重复尝试协议安全，对齐 GeekFlashCore 参考实现）：此前第一个签名超时就放弃，855 这类 loader 校验不同公钥的机型永远试不到后面几个；错误仍不向上抛（避免外层误判重连）。
- 认证全部失败的提示改为如实描述：不再说「全部被设备拒绝」（此前只试了 1 个），改为说明引导需要签名，并建议「粘贴该机型自定义签名」或「换一条免授权引导」；日志面板的兼容签名进度同步改为「兼容签名 n/5 未通过，继续尝试下一个」。

## 改动文件
- `ui/RomToolsDialog.slint`（新增）、`ui/pages/RomToolsPage.slint`（删除）
- `ui/main.slint`（新增弹窗挂载与 `go-to` 入口分流；工作台/安卓工具箱原有点击回调不变）
- `ui/theme/theme.slint`（辅助文字实色）
- `third_party/femtovg/src/text.rs`、`Cargo.toml`、`Cargo.lock`（撤销全局加粗补丁，回到官方 femtovg）
- `crates/kun-ui/tests/rom_tools_contract.rs`、`crates/kun-ui/tests/ui_text_contract.rs`、`crates/kun-ui/tests/menu_contract.rs`
- `crates/kun-ui/src/main.rs`（仅新增 debug 专用弹窗/快照预览开关；release 编译时整段裁掉）
- `crates/kun-edl/src/firehose.rs`、`crates/kun-edl/tests/protocol.rs`（无上限流式读测试：256 MiB+4096；内置签名逐个尝试）
- `crates/kun-app/src/edl_session.rs`、`crates/kun-ui/src/plain_text.rs`（认证失败提示与日志面板措辞）
- `crates/kun-cli/src/main.rs`、`crates/kun-ui/tests/edl_readback_port_contract.rs`
- `crates/kun-app/src/diag_extra.rs`、`crates/kun-app/src/flash_session.rs`（默认备份大小上限=0）
- `crates/kun-server/src/routes/admin_api.rs`、`crates/kun-server/tests/api_contract.rs`（批量删除接口 + 权限/文件/幂等测试）
- `_archive/server/server.js`、`_archive/server/console/console.js`、`_archive/server/console/console.css`、`tools/check-console.js`（线上官网控制台）

## 验证
- `cargo test -p kun-ui --test rom_tools_contract --test ui_text_contract --offline`：5 项通过。
- `cargo build -p kun-ui --offline`：调试构建通过。
- 在 920×590 的 1:1 预览中做了 Slint 渲染器快照验收：浅色新岁 / 标准纯白主题、深色主题、Meta 默认 / 高级展开、OFP 页签、工作台全页，共 6 个状态；辅助文字可读、字重正常、弹窗无截断和溢出。
- `cargo test -p kun-ui --tests --offline -- --skip apatch_rejects_kernel_without_kallsyms`：**267 项通过**（23 个测试套件）、3 项保留 ignored、1 项按名称过滤。全量未过滤运行时，唯一失败是 `root_engine::tests::apatch_rejects_kernel_without_kallsyms`：MSYS 的 `kptools.exe` 在沙箱里无法创建 signal pipe（Win32 error 5），属于本机测试环境的子进程限制，与本次改动无关。
- 内置签名测试改为 `builtin_signature_tries_all_candidates_without_propagating_transport_errors`：空流上 5 个签名全部发送、不向上抛错、有「全部未通过」收尾日志。`cargo test -p kun-edl --offline` 30+46 项、`cargo test -p kun-app --lib --offline` 178 项、`cargo test -p kun-ui --tests --offline`（跳过沙箱限制用例）**268 项**全部通过。
- 官网引导库部署校验：线上索引 `小米免授权引导/855` 已指向 771,792 字节的免授权 programmer（sha256 与 `欧加/SM8150_…/DevprgProgrammer1.elf` 一致、无认证门字符串）；「（需签名）」原引导均在；公网 `/api/v2/loaders/firehose/index` 共 115 条。
- `cargo test -p kun-edl --test protocol --offline`：**46 项通过**；其中 `raw_file_read_has_no_size_cap_and_streams_in_bounded_memory` 用按需生成的假设备流式读 256 MiB + 4096 字节，逐字节验证首尾、固定 1 MiB 请求，证明不靠 Vec 整块分配。
- `cargo test -p kun-app --lib --offline`：**178 项通过**、1 ignored（含新默认不限制大小、显式阈值兼容的单测）。
- `cargo test -p kun-server --test api_contract --offline`：**37 项通过**（包括批量删除仅开发者、越权不动文件、重复 id 去重、混合不存在 id 跳过、真实文件与数据库行全删、未选中日志保留、再次删除幂等）。
- `cargo test -p kun-ui --test edl_readback_port_contract --offline`：**4 项通过**；`cargo check -p kun-cli --offline` 通过。
- Node：`node --check server.js`、`node --check console.js` 通过；`node tools/check-console.js` 全部检查通过（125 个交互动作、154 个 getElementById 引用、CSS/语法/关键标记）。
- 官网部署校验（2026-12-27）：先备份；`server.js` + console 三件套上传后 sha256 与本地一致，pm2 `KunClient-server` 重启后 health/version=200，未登录访问 batch-delete（v2 / v1 重写）与单删均为 401（说明路由已挂并走鉴权）；公网 `https://kunawa.cn/console/console.js` 与 `.css` 已含多选/批量删除标记。
- 1.0.12 client release 构建通过（`cargo build --locked --release -p kun-ui --offline`，嵌入资源包 SHA-256 `0d6c40d57a913ab81c607ebed73608091f4a515291ab16d7e7e336ad66faef48`，与上一轮候选完全一致）；strip + UPX 后 9,691,648 字节，追加 bundle 后 37,259,662 字节，尾部 `KCEMBED1` 正确。
- 最终脱环境冒烟（隔离 `KUN_STATE_ROOT`，不设 debug 预览）：`--version` 返回 `1.0.12`；GUI 启动 12 秒未崩溃；内嵌资源在隔离目录展开 64 个文件，`adb.exe`、`scrcpy.exe`、`magiskboot.exe`、`ksud.exe`、`kptools.exe` 均已落地。
  - **候选包 v3（含小米 855 签名修复）**：37,260,174 字节（strip+UPX 后 9,692,160），SHA-256 `6a328adb67439e51218a46138363410f76742340565b9cfda608b007e4564be6`，冒烟通过。

## 产物
- 单文件候选包：`deliverables/1.0.12/KunClient-1.0.12.exe`
  - 大小：37,260,174 字节（35.54 MiB）
  - SHA-256：`6a328adb67439e51218a46138363410f76742340565b9cfda608b007e4564be6`
  - 同目录保留 `KunClient-1.0.12-SHA256.txt`、`release-1.0.12.md` 与 6 张 1:1 预览图：工作台字体、Meta 默认（浅色新岁）、高级选项展开、OFP、标准纯白主题、深色主题。
- 说明：Client 仍是本地候选包，**没有上传官网/更新清单、没有改客户端线上版本**（客户端线上仍是 1.0.11）；官网 Node 服务与控制台已由本次请求更新并保留备份（服务端 `server.js.bak-...-batchlogs`、`console.old-batchlogs-...`）。
