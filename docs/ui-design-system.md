# KunClient 官网 / 控制台设计规范

> 状态：**v7「与客户端一致」已上线**（2026-11-17）。
> 上一版「方向 A 仪器稿」已被用户否决并整体撤除，本文档不再保留那套令牌。

---

## 0. 唯一原则

**官网与控制台不自造设计语言，直接对齐桌面客户端。**

用户在官网看到的，就是打开程序后会看到的那套东西。任何「我觉得这样更好看」
的发挥，只要和客户端不一致，就是错的 —— 这是上一版被否掉的根本原因。

---

## 1. 令牌（唯一来源：`src/cpp/ui/theme/ThemeManager.cpp` 的 `kLightTokens`）

改配色前**必须先去对那个文件**，不要在这里凭空写值。

```css
/* 面 */
--bg:          #f6f7f9;   /* 页面底 */
--surface:     #ffffff;   /* 卡片 */
--surface-alt: #f8fafc;   /* 表头 / 只读框 / 条纹底 */
--surface-3:   #f1f4f8;   /* 悬停 / 禁用底 */

/* 线 */
--border:        #e4e7ec;
--border-subtle: #eef1f5;
--line-strong:   #d0d5dd;

/* 字 */
--text:          #0f172a;
--text-muted:    #475467;
--text-faint:    #667085;
--text-disabled: #98a2b3;

/* 强调 */
--accent:        #2563eb;
--accent-hover:  #1d4ed8;
--accent-subtle: #eff4ff;
--accent-text:   #ffffff;

/* 语义 */
--success: #087443;   --success-bg: #ecfdf3;
--warning: #b54708;   --warning-bg: #fffaeb;
--danger:  #b42318;   --danger-bg:  #fef3f2;
```

**对比度**（压白底）：`--accent` 5.17:1 ✅、`--success` 5.85:1 ✅、
`--warning` 5.43:1 ✅、`--danger` 6.57:1 ✅、`--text-muted` 7.5:1 ✅、
`--text-faint` 4.9:1 ✅。**不得再浅**。

---

## 2. 圆角：只有 4 / 8（客户端红线）

```
--r-sm: 4px   控件：按钮 / 输入框 / 徽标内块 / 侧栏项
--r:    8px   承载面：卡片 / 面板 / 弹窗 / 表格容器
--r-pill: 999px  胶囊：标签 / 开关
```
`ThemeManager.h` 明文规定「圆角只允许 4 和 8 两档」。
`tools/check-out.js` 会扫描产物 CSS，出现其它取值即失败（`6px` 只给 logo 图标例外）。

---

## 3. 阴影：克制三档

```css
--shadow-sm: 0 1px 2px rgba(16,24,40,.05);
--shadow-md: 0 4px 8px -2px ..., 0 2px 4px -2px ...;
--shadow-lg: 0 20px 40px -12px ..., 0 8px 16px -8px ...;
```
**禁止**：`Npx Npx 0` 形式的硬投影（那是上一版仪器稿的冲压件语汇，已撤除）；
禁止大圆角 + 重阴影的「玻璃卡片」堆叠。

---

## 4. 排版

- 中文标题**不加负字距**（会把笔画压到一起）；只有拉丁文 `KunClient` 可用 `-0.01em`。
- 字重上限 `700`；**不要用 750/800**，微软雅黑在极粗时笔画糊成团。
- 元信息（版本号、时间戳、页码、行内代码）用 `--mono`，读数加 `tabular-nums`。
- 字号：官网正文 15.5 / 次要 14 / 说明 13；控制台正文 13 / 次要 12.5 / 说明 11.5。

---

## 5. 首页结构（官网）

```
导航 → 首屏（左文案 + 右真实截图）→ 协议条 → 01 能力速览 →
02 能力全景（三块模块）→ 数据带 → 03 使用流程 → 04 界面一览（真实截图）→
05 下载安装 → 06 技术规格 → 07 常见问题 → 08 关于 → 页脚
```

### 5.1 🔴 只用真实截图，禁止手绘 mockup

上一版最大的问题之一是**用 div 手搓假 UI** 冒充产品截图。现在：

```bash
# 客户端自带截图探针，页面 key 见 src/cpp/ui/MainShell.cpp 的 addPage()
$env:PATH = 'E:\msys64\mingw64\bin;' + $env:PATH
$env:KC_SKIP_LOGIN='1'; $env:KC_SKIP_LICENSE='1'; $env:QT_QPA_PLATFORM='offscreen'
.\src\cpp\build\KunClient.exe --screenshot out.png --page EdlFlash
```

- `build/` 目录**不含 Qt DLL**，必须把 MSYS2 的 `mingw64\bin` 加进 PATH 才能跑。
- `--page` 要的是**页面 key**（`EdlFlash` / `MtkFlash` / `Settings`…），不是标题。
- 截图落 `_archive/website/public/shots/`，文件名语义化（`device-home.png` / `edl.png`）。
- 换版时重跑截图即可；`tools/check-out.js` 会断言产物里引用了这五张图，
  防的是「哪天又退回手绘或干脆没图」。

### 5.2 下载口径

`QQ_GROUP_URL` 是**唯一**对外下载落点。产物里出现任何 `/assets/*.exe`、`.7z`
或 Gitee mirror 直链即判失败。`site.downloadEnabled === false` 时收起下载区、
首屏下载按钮与全部版本号。

---

## 6. 控制台结构

```
_archive/server/console/
├── index.html     结构（登录页 + 应用外壳）
├── console.css    全部样式（单一浅色，无 data-theme）
└── console.js     全部逻辑（单 IIFE，无 import/export、无构建）
```

**只做浅色**：没有主题切换、没有 `kun_theme`、没有 `[data-theme="dark"]`。

**动作一律走 `data-act` 事件委托**，不写 `onclick`（服务端字符串进模板必须 `esc()`）。

### 6.1 按钮角色

| 角色 | 样式 | 用途 |
|---|---|---|
| `.btn.solid` | 蓝底白字 | 主操作，一屏最多一个 |
| `.btn` | 白底 1px 边框 | 次操作 |
| `.btn.ghost` | 无底无边 | 弱操作 |
| `.btn.danger` | **红字红边，不实心** | 危险操作（客户端红线：无实心红按钮） |

---

## 7. 验收（改完必须跑）

```bash
node tools/check-console.js       # 控制台 11 项
node tools/check-out.js           # 官网产物断言
cd _archive/website && npm run build
```

截图验收注意：**必须加 `--force-prefers-reduced-motion` 并给足
`--virtual-time-budget`**，否则会拍到数字滚动/淡入到一半的中间帧，
看起来像 bug（实测把 17 拍成 7、100% 拍成 39%）。

---

## 8. 部署

```bash
$env:DEPLOY_HOST='<服务器>'; $env:DEPLOY_USER='root'
node tools/deploy-website.js     # 原子切换，旧版留 website.old
node tools/deploy-console.js     # 同理，留 console.old
```
线上由 nginx 反代 `127.0.0.1:3000`，对外域名 `kunawa.cn` / `kunawa.xyz`；
`3000` 端口不对公网开放，**验证要走域名或服务器内 curl**。
