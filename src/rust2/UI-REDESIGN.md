# KunClient Rust 版 UI 视觉改版

> 当前方向（2026-11-30）：**flat-refine**，去掉玻璃、壁纸渐变、柔光团和漂浮大圆角卡片，
> 改成扁平、实色、细线的桌面工具界面；下方 liquid-refine 内容保留为历史记录。
>
> 实施范围：`crates/kun-ui/ui/**`（Slint），不涉及业务逻辑与 Rust 侧接口。

## 0. 当前落地：flat-refine

- 窗口 / 面板 / 表格 / 日志全部实色：`Theme.bg` 为窗口底色，`Theme.surface` 为面板，1px `card-border` 分层。
- 圆角压到 4 / 6 / 8px，移除所有 `drop-shadow` 和顶部高光；进度条与状态标签不再用胶囊。
- 强调色换成中性 Windows 蓝（浅 `#0067C0` / 深 `#1F6FEB`），只用于焦点、当前页签 2px 下划线、主操作按钮。
- 工作台铺满窗口：工具栏 44px + 最近操作 23px，状态栏 24px；危险按钮默认与中性按钮同款，仅在待确认时变红。
- 空表提示改为左上角单句操作指引；页脚提示改为灰色弱化，不再滚动红字。
- 工作台下拉框改为自绘 `SelectBox`，不再用原生 `ComboBox`（原生控件在深色主题下仍是浅色块，破坏一致性）。
- 令牌名与 `GlassPlate` / `GlassPill` 组件名保留为兼容别名，页面代码无需改名。
- 交互细节：危险按钮进入「确认?」后 5 秒自动复位；长任务期间主操作按钮压暗并禁用，防止重复排队；分区表整行可点并有 hover 反馈；所有 hover / 焦点变化补 120~140ms 过渡。
- 验证：`cargo check -p kun-ui` 通过；`KUN_UI_PREVIEW=1` debug 预览深浅色截图均已核对。

---

## 历史方向：liquid-refine（已被上面取代）

> 方向来源：`prototype/liquid-refine/DESIGN.md`（2026-11-01 选定）。

## 1. 核心原则

1. **材质分两层**
   - `chrome`（玻璃）：顶栏、状态胶囊、悬浮菜单、页面返回胶囊。低不透明度 + 1px 描边 + 顶高光。
   - `content`（承载面）：卡片、表格、日志、表单。近实色（`Theme.card-solid` / `Theme.plane`），
     正文永远不直接压在壁纸上。
2. **强调色克制**：只有主操作（`写分区` / 登录按钮）用实心强调色；
   危险操作只染字与描边，不做实心红按钮。
3. **圆角 / 间距**：8 / 12 / 16 / 22 / 999px；元数据 11px，正文 12~13px，标题 15px，读数 26px。
4. **中文不吃负字距**：`KunClient` 字标允许 `-0.2px`，中文标题不加。
5. **不新增动画**：沿用已有 140ms 色彩/宽度过渡。

## 2. 令牌落点

全部集中在 `ui/theme/theme.slint`（全局单例 `Theme`）：

| 组 | 令牌 |
|---|---|
| 壁纸 | `wallpaper-top / bottom / glow-a / glow-b` |
| 玻璃 | `chrome-bg / chrome-line / chrome-hi` |
| 承载面 | `plane / content-card / card-solid / label-scrim` |
| 细线 / 安静控件 | `line-liquid / line-strong-liquid / quiet-fill / quiet-hover` |
| 圆角 | `r-sm(8) / r-md(12) / r-lg(16) / r-xl(22) / r-pill(999)` |
| 强调 / 语义 | `accent(#0A84FF / #007AFF)`、`success / warning / danger` |

原产品风令牌保留为别名，19 个页面无需一次性改色。

## 3. 主要文件

- `ui/widgets/glass.slint`：新增，玻璃原语 `GlassPlate` / `GlassPill`。
- `ui/main.slint`：壁纸底层 + 玻璃页面容器 + 玻璃返回胶囊；页面态不再挂白色横条。
- `ui/Workbench.slint`：工作台全量换色；顶栏改玻璃；左右卡改 content 面；
  分区表 / 按钮 / 进度条 / 状态岛 / 页脚统一令牌与字号。
- `ui/widgets/{buttons,widgets,panels}.slint`：按钮、卡片、徽标、日志/对话框统一圆角与危险色规则。
- `ui/LoginWindow.slint`：登录窗改用同一套令牌；主按钮为唯一实心强调色按钮。
- `ui/pages/SettingsPage.slint`：仅同步主题预览块的强调色（预览块里的硬编码色是刻意保留的）。

## 4. 验证

```powershell
$env:PATH = 'C:\Users\Administrator\.cargo\bin;' + $env:PATH
cd src\rust2
cargo check -p kun-ui
cargo build -p kun-ui

$env:KUN_UI_PREVIEW='1'
.\target\debug\kun-ui.exe   # debug 构建跳过登录，直接进工作台
```

深/浅两套主题均已截图核对：玻璃顶栏能透出壁纸柔光，表格与读数区保持不透明。（该结论属于已弃用的 liquid-refine 阶段。）
