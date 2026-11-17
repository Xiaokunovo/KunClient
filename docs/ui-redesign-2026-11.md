# KunClient UI 重设计 · 产品风（2026-11）

> 状态：✅ 已落地（2026-11）。3.0.0 的设备主页 / 主题色 / 界面字体即此方案。


> 交付物：`src/cpp/resources/app.qss`（唯一外观模板）+ `ui/theme/ThemeManager`（令牌表）
> + `ui/widgets/UiKit.*`（组件层）+ `ui/MainShell.*`（外壳）+ 全部页面/对话框重排。
> 验收：`kc-ui-layout-tests`、`kc-theme-contrast-tests`、`kc-edl-flash-ui-tests`、
> `kc-mtk-merge-ui-tests`。

---

## 0. 一句话

**换了三层：材质换成实色分层、结构换成「页面头 + 大卡片」、配色换成一套过 AA 的令牌；
并顺手把「一份模板两套主题」从口号落成了机制** —— 深色不再是另一份 QSS。

---

## 1. 这次到底修了什么（都有实测依据）

| # | 旧问题 | 证据 | 现在 |
|---|---|---|---|
| 1 | **页面没有标题**：外壳只调 `page->setTitle()`，从不渲染；`PageHeaderBar` 存在但 20 个页面全没使用 | 每页打开就是一堆卡片，看不出「这是什么页、主操作在哪」 | 外壳统一挂页面头（标题 + 副标题 + 右侧动作区），副标题由 `addPage()` 声明 |
| 2 | `--dark` 探针**失效**：`main.cpp` 设了深色，`MainShell` 构造函数又用注册表盖回浅色 | 实测 `--dark` 截图与浅色字节完全相同 | 构造期跟随 `ThemeManager`，只渲染不落盘；`--light/--dark` 现在真的生效 |
| 3 | 两套 QSS 各写死 58/59 个 hex（合计 111 个），长期漂移 | 同一规则两边值不同 | **单一模板 `app.qss`**，0 个写死 hex，浅/深只差令牌值 |
| 4 | 通知条构造即常驻：全项目只有设置页没 `hide()`，页面顶部挂一条只有「i」的怪条 | 设置页截图顶部 | `NotificationBar` 构造即 `hide()`，有内容才淡入 |
| 5 | 设置页把按钮做成输入框外观、列表密度过松 | 截图 | 分段控件切主题 + 圆点选强调色 + 「标签/控件/说明」三行结构 + 粘底保存条 |
| 6 | `QSpinBox` 露出系统黑色三角箭头 | 设置页截图 | 全局换 `Fusion` 样式（不依赖平台绘制，吃 QSS/调色板） |
| 7 | 状态栏是一排破折号，三组读数被切成碎片 | 所有页底部 | 三组（设备 / 任务 / 传输），组内靠留白、组间一条线 |
| 8 | 对比度不达标：`#8A93A0` 3.11:1（`statusLabel` 全用它）、`#0A84FF` 压白 3.65:1 | WCAG 计算 | 新令牌全部 ≥4.5:1，并由 `kc-theme-contrast-tests` 钉死 |
| 9 | 页面布局溢出（EDL/MTK/Fastboot 右侧被裁切） | 布局冒烟测试报「控件被压扁 / 横向滚动条」 | `kc-ui-layout-tests` 在双主题 × 三档窗口下强制不溢出 |
| 10 | 死代码：`Ios*` 控件 9 个文件、0 外部引用 | `grep` 结果为 0 | 保留 `IosSwitch`（被死代码互引），其余待清理（见 §7） |

---

## 2. 令牌（唯一取色口径）

`ui/theme/ThemeManager.h` 的 `ColorToken` 枚举是**唯一**的颜色入口。
QSS 里写 `%TOKEN%`，C++ 里写 `ThemeManager::instance().color(ColorToken::X)`。
**两边都不许出现写死的 hex** —— 写死的值在深色主题下就是一块浅色补丁。

| 令牌 | 浅色 | 深色 | 用途 |
|---|---|---|---|
| `Bg` | `#F6F7F9` | `#0E1116` | 页面底 |
| `Surface` | `#FFFFFF` | `#151A21` | 卡片 |
| `Surface2` | `#F8FAFC` | `#1A2028` | 表头 / 只读框 / 状态栏 |
| `Surface3` | `#F1F4F8` | `#212832` | 悬停 / 禁用底 |
| `Border` / `LineStrong` / `LineHover` | `#E4E7EC` / `#D0D5DD` / `#98A2B3` | `#2A313B` / `#2E3641` / `#3D4653` | 卡片 / 输入框 / 悬停描边 |
| `Text` / `TextMuted` / `TextFaint` | `#0F172A` / `#475467` / `#667085` | `#E7EBF0` / `#A9B4C0` / `#8C98A6` | 四级文字（每档约 1.4 倍对比度） |
| `TextDisabled` | `#98A2B3` | `#5C6672` | 禁用字 |
| `Accent` | `#2563EB` | `#6EA8FF` | 唯一强调色 |
| `AccentText` | `#FFFFFF` | `#06121F` | 压在强调色上的字 |
| `Ok` / `Warning` / `Danger` | `#087443` / `#B54708` / `#B42318` | `#4ADE80` / `#F2B44C` / `#FF7B72` | 语义色 |

**为什么浅色强调色从 `#0A84FF` 换到 `#2563EB`**：前者压白底 3.65:1、压自己的淡底
`#E9F2FF` 只有 3.23:1，做正文/按钮文字都不达标；`#2563EB` 压白底 5.17:1、
压 `#EFF4FF` 4.69:1，两档都过 AA，同一个色相也不改变品牌观感。

🔴 **`AccentText` 不派生**：它是「压在主色上的字」，浅色是白、深色是深蓝黑，
跟着用户自定义色算会算出一个颜色相近、对比度反而更低的字。

---

## 3. 结构与规范

### 3.1 外壳（`MainShell`）

```
┌──────────────────────────────────────────────────────────────────┐
│ 顶栏 54px：KunClient v2.3.5 │ 设备 / 刷机 / EDL │  设备胶囊 ☾ ⌘K   │
├────────────┬─────────────────────────────────────────────────────┤
│ 侧栏 240px │ 页面头：标题 20px + 副标题 13px + 右侧主操作          │
│ 概览        │─────────────────────────────────────────────────────│
│ 刷机 (7)    │                                                     │
│ 设备 (6)    │ 页面栈（每页：大卡片 + 底部操作/进度/日志）            │
│ 工具 (3)    │                                                     │
│ 系统 (2)    │                                                     │
│  « 收起     │                                                     │
├────────────┴─────────────────────────────────────────────────────┤
│ 状态栏：设备 COM7 · 模式 EDL · 已连接 │ 任务… │ 18.4 MB/s 1.2/4.4G 42% │
└──────────────────────────────────────────────────────────────────┘
```

- 侧栏可折叠到 64px（图标模式，文字进 tooltip）；`Ctrl+K` 命令面板按名字跳页
  —— 22 项全部展开需要滚动，键盘跳转比翻列表快。
- 顶栏设备胶囊是「一眼看设备」的入口，状态栏是「细读」的入口，两者同源 `ShellStatus`。
- 页面头是**外壳**挂的：`addPage()` 的 subtitle 参数 + `BasePage::contributeHeaderActions()`。
  页面不再自己画大标题（旧页面里那套 `QLabel#title` 正在随批次下线）。

### 3.2 组件（`ui/widgets/UiKit.h`）

| 组件 | 用来替代 |
|---|---|
| `Card(title)` | 20 个页面各写一遍的 `new QFrame + setObjectName("card")` |
| `FieldRow(label, ctrl)` | 各页 `makeRow(label, ctrl, 150/120/96)` 三种标签宽度混用 |
| `StatTile(label)` | 设备读数 / 速率 / 大小 / 百分比 |
| `StatusPill(text, tone)` | 连接态、就绪、缺失、校验通过 |
| `EmptyState(title, text)` | 「暂无数据」灰字占位 |
| `SectionHeader` / `makeSeparator` | 卡片内分组 |
| `setButtonRole(w, role, small)` | 五种旧按钮 objectName 混用 |

**按钮四角色**（`btnPrimary` / `btnSecondary` / `btnGhost` / `btnDanger`，外加
`btnDangerSolid` 只给终局确认）：一屏最多一个 `btnPrimary`。

### 3.3 间距

- 页面：`28 / 24 / 28 / 16`；卡片间距 16~20；卡片内边距 `20 / 16 / 20 / 18`。
- 圆角三档：小控件 8、控件 10、卡片 16、弹窗 20。
- 字号：正文 13、次要 12、说明 11.5、页标题 20-650、卡片标题 14-650、大数字 26-650。
- **读数一律 tabular-nums**（等宽数字），保证速率/大小/百分比竖向成列。

---

## 4. 三条机制（不是风格约定，是防回归）

1. **`kc-theme-contrast-tests`**：两套主题 × 所有「文字令牌 × 承载面」组合断言
   ≥4.5:1（非文本 ≥1.4:1）。改配色立刻红 —— 这条测试一上线就抓出了深色
   `TextFaint` 4.28:1 的问题。
2. **`kc-ui-layout-tests`**：20 页 × 双主题 × 三档窗口（1152/1280/1440），断言
   ①页面头非空 ②无横向滚动条 ③无控件被压到小于 `minimumSizeHint` ④无控件宽于窗口。
   排版坏了程序不报错，只有这条能抓。支持 `KC_UI_TEST_PAGES=a,b` 只跑指定页（并行改版用）。
3. **`tools/gen-qss-tokens.py`**：旧 QSS → 令牌模板的转换器 + `--check` 模式
   （报告未映射的写死色值）。QSS 里再出现 hex，跑一下就报出来。

---

## 5. 已知取舍

- **窗口最小尺寸从 1024×680 提到 1152×740**。双栏刷机页（EDL/MTK）的最小内容宽
  在 1024 下装不下，以前是「拖小就裁切」。宁可卡住最小尺寸，也不让按钮被切一半。
- **Fusion 基础样式**。代价是原生控件（滚动条、数字框箭头、菜单）形状变成 Qt 风格；
  好处是不再依赖系统主题、QSS 与调色板能真正生效。
- **两套选择器并存**：旧 objectName（`primaryButton` 等）在 `app.qss` 里保留了映射，
  避免尚未重排的页面掉样式；新代码一律用 `UiKit` 角色名。

---

## 6. 逐页版式

| 类型 | 页面 | 结构 |
|---|---|---|
| 双栏工作台 | EDL、MTK、Fastboot、欧加线刷、小米线刷、可视刷写、Payload、批量刷机 | 左配置卡 + 主表格 + 右/下日志 + 粘底进度 |
| 单列表单 | 设置、关于、安卓工具、投屏、应用管理、文件传输、命令行、云端驱动 | 卡片两列自适应网格（窄窗口堆叠） |
| 概览 | 设备主页 | 左「本机设备」面板（身份区 + 读数砖 + 21 项读数）+ 右操作栈：快捷操作 → 就绪检查 → 最近刷机 → 默认折叠的执行日志（2026-11-16 重做） |

---

## 6.5 关闭窗口必崩（本次修掉的运行时 bug）

重设计收尾时做「每页截图逐张过」的验收，发现新构建**每次退出都段错误**
（0xC0000005），而改版前的 2.3.4 二进制 exit=0。这不是探针专有：
`--screenshot` 走的正是「qApp->quit() → shell 析构」这条路，和用户点关闭窗口完全一致。

**定位过程**（记录下来是因为以后遇到同类问题可直接照做）：
1. `KC_HARD_EXIT=1` 跳过析构 → exit=0，确认崩在**析构**而不是运行期；
2. `KC_LEAK_SHELL=1` 不析构 MainShell → exit=0，锁定在 `MainShell` 析构链；
3. 逐页 `delete` + 打点，锁定到 `FileTransferPage`；
4. 装 `mingw-w64-x86_64-gdb`，拿到稳定回溯：
   ```
   #0 QStackedWidget::setCurrentWidget
   #3 QAbstractItemModel::modelReset
   #4 QListModel::~QListModel          ← 列表控件析构
   #11 QStackedWidget::~QStackedWidget  ← 栈已在析构
   #20 FileTransferPage::~FileTransferPage
   ```

**根因**：页面的「空态 / 列表互斥」回调是这样连的 ——
`connect(list->model(), &QAbstractItemModel::modelReset, this, [this]{ stack->setCurrentWidget(...); })`。
`QTableWidget` / `QListWidget` 析构时，内部 model 会**最后再发一次 modelReset**，
而此时页面自己的 `QStackedWidget` 已经进入析构；回调一执行就访问已释放的
`QStackedLayout`。页面上有这套接法的共有 3 处（FileTransfer / AppManager / DeviceHome）。

**为什么 QPointer 救不了**：对象还没析构完，QPointer 仍非空，但它的子布局已失效。
唯一可靠的时机是「派生类析构函数体最开头」——此时子控件尚未开始析构。

**修法**：在这三个页面的析构函数第一步里，把该 model → 本页的连接显式断开
（`disconnect(model, nullptr, this, nullptr)`），并把回调 `std::function` 成员置空。
**不要**用无参 `disconnect()`：它会连 `QObject::destroyed` 一起断，
Qt 会打印 `wildcard call disconnects from destroyed signal` 警告。

顺带修掉的同类隐患：
- `DeviceHomePage::detect()` 在 worker 线程里裸摸成员（`runOnUi([this])` 同样悬垂）
  → 改为 `QPointer` 守卫 + 析构里 `waitForDone()` 等池子清空。

**防回归**：`kc-ui-layout-tests` 现在会**真的构造并析构** MainShell（块作用域），
所以这类问题时序一旦回归，测试会直接崩掉而不是静默通过。

## 7. 后续（未在本次完成）

- ✅ **`ui/widgets/Ios*` 旧控件组已全清**（2026-11 本轮「全面铺开」收尾）：全部删除，CMake `UI_SOURCES` 与 `SettingsPage.h` 陈旧前向声明同步删，全仓确认无 QSS 选择器残留。
  （`IosSwitch` 同被整批删掉，全仓无残留引用）。
- ✅ 命令面板已迁到 `GlassDialog` 统一骨架（2026-11 本轮收尾）：`MainShell::openCommandPalette` 去掉手搭 QDialog/Frameless/Translucent/QFrame#commandPalette，改 `new GlassDialog(this)` + `bodyLayout()`；QSS 里 `QFrame#commandPalette` / `QLabel#commandGroup` 规则已删。
- ✅ 日志区可折叠机制补齐（`UiKit::Card::setCollapsible`）：null target 整卡可折，传日志 widget 只折日志本体（进度常驻）。
- ✅ 设置页单列表网格：`QGridLayout` → `QHBoxLayout`（窄窗 < 860px 自动 TopToBottom 堆叠）。
- ✅ 页头主操作统一搬家：`contributeHeaderActions()` 每次新建页头右侧主操作（Primary small），外壳切页 deleteLater 旧按钮契约驱动，状态经 QPointer 成员恢复。
- ✅ `ui/theme/RadiusToken::XXLarge` 等旧档位仍在（本轮未动），页面若按新规范排版应只用 8/10/16/20。
- ✅ 对话框已随全局 QSS 换肤（`ThemedMessageBox` / `LoginDialog` / `GlassDialog` 均走令牌），浮层骨架统一进 `GlassDialog`（标题 + bodyLayout + 令牌按钮，FDL 类页内嵌弹窗随迁入）；仍待未来抽出 `DialogShell` 基类。新增对话框请沿用 `AnimatedDialog` + 令牌。
  - ✅ 对话框骨架已扩：浮层统一进 `GlassDialog`（标题 + bodyLayout + 令牌按钮），FDL 进入 9008 类页内嵌弹窗随迁入。
  仍待未来抽出 `DialogShell` 基类；新增对话框请沿用 `AnimatedDialog` + 令牌。