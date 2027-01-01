// 站点与接口配置。默认使用同源相对路径（官网由 server.js 同源托管），
// 换域名（IP / kunflashtool.com）都无需改动；
// 如需指向独立后端或调试环境，可在构建时用环境变量覆盖（Vite 会在构建期内联）：
//   VITE_API_BASE / VITE_CONSOLE_URL / VITE_ADMIN_URL / VITE_ADMIN_EMAIL
//   （同时兼容旧的 NEXT_PUBLIC_* 变量名，避免部署脚本里已有的环境变量失效）
const env = import.meta.env;

export const API_BASE = env.VITE_API_BASE ?? env.NEXT_PUBLIC_API_BASE ?? "";

export const CONSOLE_URL = env.VITE_CONSOLE_URL ?? env.NEXT_PUBLIC_CONSOLE_URL ?? "/console/";
export const ADMIN_URL = env.VITE_ADMIN_URL ?? env.NEXT_PUBLIC_ADMIN_URL ?? "/admin/";
// 对外联系邮箱（法务文档、页脚「邮箱联系」都用它）。
// 注意：它**不**等于服务端 config 的 admin_email（那是收信/发通知用的机器邮箱），
// 用户明确要求对外展示只暴露下面这个 QQ 邮箱，别擅自"统一"成 admin_email。
export const ADMIN_EMAIL =
  env.VITE_ADMIN_EMAIL ?? env.NEXT_PUBLIC_ADMIN_EMAIL ?? "2089449185@qq.com";

// 🔴 唯一对外下载入口：QQ 群【Kun awa Client qwq】。
// 2026-11-17 用户要求：官网不再直接提供 .exe 安装包下载，统一引导加入 QQ 群获取
// （群文件即最新安装包）。组件里不得硬编码任何 /assets/*.exe 或 mirror 链接，
// 都从这里取。客户端自更新通道走服务器 app_settings.download_url，与此常量无关。
export const QQ_GROUP_URL =
  "https://qun.qq.com/universal-share/share?ac=1&authKey=jxLMeVhuhf6AgmaNQRkXj8dS%2BJNqqjP4XQFIupUhIMYQ4ahE1gxV4lkBuusp1fPN&busi_data=eyJncm91cENvZGUiOiIxMTMxMjA4MDQwIiwidG9rZW4iOiJwZ1dUWmh3WVphT1U1MmNGSElUbXNTRVMrMTV6OTdFREgrUk5Ub3U0elBDTFhxOStrSlVQYTR6OG5XUjUwZFVXIiwidWluIjoiMTQ5NzI1NTc5OSJ9&data=tSM1aKaM9O-dAn_iGh8SqOIeltMPAiJR6PljbqJznlIrmlguX7F8YKsqf6IMY5tQ2HcyLYN9YoROwUJVt3SuBQ&svctype=4&tempid=h5_group_info";

// 对外下载 = 加入 QQ 群获取。FALLBACK 只在 /api/app/version 不可达时兜底 CTA 用。
export const FALLBACK_DOWNLOAD = QQ_GROUP_URL;

export const NAV_LINKS = [
  { href: "/", label: "首页" },
  { href: "#features", label: "功能" },
  { href: "#records", label: "刷机记录" },
  { href: "#plans", label: "订阅" },
  { href: "/terms/", label: "用户协议" },
  { href: "/privacy/", label: "隐私政策" },
  { href: "/disclaimer/", label: "免责声明" },
  { href: "#about", label: "关于" },
];

/* ==========================================================================
   能力面口径 —— 全部对齐客户端真源，改这里之前先看这两处：
     ① 客户端导航表：src/cpp/ui/MainShell.cpp  registerPages()
        刷机 6 页 Qualcomm / FASTBOOT / Payload / 欧加线刷 / 小米线刷 / MTK
              （另有 FDL、可视刷写两个隐藏页，由 Qualcomm / FASTBOOT 页内入口跳转）
        工具 7 页 主页 / 安卓工具 / 投屏 / 应用管理 / 文件传输 / 命令行 / 云端驱动
        其他 2 页 设置 / 关于                                    → 共 17 页
     ② 服务端功能目录：server/server.js  FEATURE_CATALOG（20 项）/ MODULE_CATALOG（m1 m2 m3）
        功能清单由 /api/app/limits 实时下发，不在本站写死任何数字。
   🔴 2026-10-13：功能目录对齐过一轮 —— 删掉从未实现的 edl.oneclick（EDL 一键刷写），
      补上真实存在却漏登的小米线刷（xiaomi.flash）。「能力全景」三卡改为跟
      /api/app/limits 实时渲染（见 components/Pillars.vue）：控制台里迁移 / 取消
      功能归属后，官网刷新即同步，不需要重新构建部署。
   ========================================================================== */

/** 「能力速览」六格。编号、协议名、一句话说明 —— 只讲这台工具真正做的事。
 *  完整能力面见下面的 MODULES（由 /api/app/limits 实时下发）。 */
export const CAPS = [
  { no: "01", proto: "EDL 9008", title: "救砖级底层写入", desc: "绕过系统直接对 UFS / eMMC 写分区，连 Fastboot 都进不去的机器也能拉回来。" },
  { no: "02", proto: "FASTBOOT", title: "槽位识别与快刷", desc: "自动识别 A/B 槽位与当前活动槽，boot / dtbo / vbmeta 按槽位写入。" },
  { no: "03", proto: "MTK BROM", title: "联发科可视化读写", desc: "BROM 握手与 DA 高速通道，解析 scatter 与设备 GPT，分区表勾选读写擦。" },
  { no: "04", proto: "GPT / LUN", title: "按分区勾选即刷", desc: "逐 LUN 解析分区表，可搜索、可分组勾选，只动你选中的那几个。" },
  { no: "05", proto: "OFP / OPS", title: "欧加线刷固件", desc: "直接解析厂商 OFP / OPS 包，不必先手工转成 rawprogram 再刷。" },
  { no: "06", proto: "SCRCPY", title: "投屏与键鼠接管", desc: "内置 scrcpy，刷机前后都能在电脑上直接操作设备、看进度。" },
];

/** 功能 key → 「能力全景」卡片里的一行文案。
 *  键必须是服务端 FEATURE_CATALOG 里真实存在的 key；卡片由 Pillars.vue 按
 *  /api/app/limits 下发的模块归属实时拼装，本表只负责「每个功能怎么描述」。
 *  新增 / 删除功能时：先改 server.js 的 FEATURE_CATALOG，再补这里的一行。 */
export const FEATURE_HINTS: Record<string, string> = {
  // 模块1 刷写与擦除
  'edl.write': 'Qualcomm · EDL 9008 写入指定分区',
  'edl.erase': 'Qualcomm · 擦除 / 格式化分区',
  'edl.gpt': 'Qualcomm · GPT 分区表写入 / 修复',
  'fastboot.flash': 'FASTBOOT · 槽位识别与快刷',
  'fastboot.erase': 'FASTBOOT · 擦除 / 格式化',
  'fastboot.bl': 'FASTBOOT · 引导锁解锁 / 回锁',
  'oneplus.flash': '欧加线刷 · OFP / OPS 一键刷写',
  'xiaomi.flash': '小米线刷 · flash_all 三档脚本',
  'mtk.flash': 'MTK · BROM 握手 / scatter 可视化刷写',
  // 模块2 读取与备份
  'edl.readtable': '分区表 · 按 LUN 分组读取，可搜索',
  'edl.backup': '分区回读 · 导出为镜像文件',
  'payload.extract': 'Payload · 超级镜像分区提取',
  'mtk.read': 'MTK · BROM 分区表读写与备份',
  // 模块3 专项与工具
  'android.tools': '安卓工具 · OFP / OPS / Super 处理',
  'mirror.scrcpy': '投屏 · scrcpy 键鼠接管',
  'app.manage': '应用管理 · 卸载 / 冻结 / 备份 APK',
  'file.transfer': '文件传输 · 拖放与批量安装',
  'cmd.shell': '命令行 · ADB 与 Fastboot 指令台',
  'driver.cloud': '云端驱动 · USB / ADB / MTK 驱动下载',
};

/** 三块模块的静态回落版（仅 /api/app/limits 拉不到时使用）。
 *  🔴 必须与 FEATURE_HINTS + 服务端默认归属保持一致：Pillars.vue 优先渲染实时配置，
 *     这里只是「接口不可达」时的兜底，别把它当成第二份真相。
 *     校验入口：tools/check-modules-drift.js（对着 server.js 的默认分类逐项比对）。 */
export const MODULES = [
  {
    no: '01',
    glyph: 'chip',
    moduleId: 'm1',
    title: '刷写与擦除',
    desc: 'EDL / Fastboot / MTK 刷写、擦除、GPT 与引导锁操作。',
    items: [
      'Qualcomm · EDL 9008 写入指定分区',
      'Qualcomm · 擦除 / 格式化分区',
      'Qualcomm · GPT 分区表写入 / 修复',
      'FASTBOOT · 槽位识别与快刷',
      'FASTBOOT · 擦除 / 格式化',
      'FASTBOOT · 引导锁解锁 / 回锁',
      '欧加线刷 · OFP / OPS 一键刷写',
      '小米线刷 · flash_all 三档脚本',
      'MTK · BROM 握手 / scatter 可视化刷写',
    ],
  },
  {
    no: '02',
    glyph: 'layers',
    moduleId: 'm2',
    title: '读取与备份',
    desc: '读取分区表、分区备份 / 导出镜像、Payload 分区提取、MTK 分区读回。',
    items: [
      '分区表 · 按 LUN 分组读取，可搜索',
      '分区回读 · 导出为镜像文件',
      'Payload · 超级镜像分区提取',
      'MTK · BROM 分区表读写与备份',
    ],
  },
  {
    no: '03',
    glyph: 'grid',
    moduleId: 'm3',
    title: '专项与工具',
    desc: 'Android 工具（OFP / OPS / Super）、屏幕镜像、应用管理、文件传输、命令行、云端驱动。',
    items: [
      '安卓工具 · OFP / OPS / Super 处理',
      '投屏 · scrcpy 键鼠接管',
      '应用管理 · 卸载 / 冻结 / 备份 APK',
      '文件传输 · 拖放与批量安装',
      '命令行 · ADB 与 Fastboot 指令台',
      '云端驱动 · USB / ADB / MTK 驱动下载',
    ],
  },
];

/** 数据带数字。⚠️ 这几个数是**结构性事实**，不是营销数字：
 *  17 = MainShell.cpp 注册页面数；6 = 刷机通道数；4 = 设备模式数（ADB/Fastboot/EDL/BROM）。
 *  改动客户端导航表时同步这里。（第 4 格是随公测/收费开关变化的，由组件追加。） */
export const SITE_STATS = [
  { to: 17, suffix: "", label: "功能页面 · 三组导航" },
  { to: 6, suffix: "", label: "刷机通道 · 高通 / 联发科 / 厂商专用" },
  { to: 4, suffix: "", label: "设备模式 · 自动识别" },
];

export const STEPS = [
  {
    title: "加入 QQ 群获取安装包",
    desc: "QQ 群【Kun awa Client qwq】文件区就是最新安装包。1.0.15 正式版为单文件 exe（约 35.5 MB），已内置 platform-tools 与 scrcpy 投屏包，下载后双击即用；群文件过期请看群公告里的最新链接。",
  },
  {
    title: "注册登录并开通订阅",
    desc: "在控制台用邮箱注册（需邮件验证码），回到程序登录即可开始。设备与刷机功能需先开通订阅：可在控制台「订阅」页或客户端订阅窗口通过爱发电开通月度 / 年度套餐；账号同时管理密钥、订阅与使用记录。",
  },
  {
    title: "连接设备",
    desc: "数据线连接手机，程序自动判断它处在 ADB、Fastboot 还是 EDL 9008；联发科机型走 BROM 通道。读取分区表或设备 GPT，勾选分区后读取、写入、擦除并复位。",
  },
];

export const SPECS = [
  { label: "支持系统", value: "Windows 10 / 11 64 位" },
  { label: "程序大小", value: "单文件约 35.5 MB · 已内置 platform-tools 与 scrcpy" },
  { label: "当前版本", value: "", isVersion: true },
  { label: "芯片支持", value: "高通 Qualcomm · 联发科 MTK" },
  { label: "设备模式", value: "ADB · Fastboot · EDL 9008 · MTK BROM" },
  { label: "界面风格", value: "2027 新岁雅致风 · 浅色 / 深色双主题" },
  // 「使用许可」不写在这里：它随控制台的公测/收费开关变化，由 Specs 组件按阶段追加
];

export const FAQ = [
  { q: "需要安装额外的运行环境吗？", a: "不需要。KunClient 1.0.15 为 Rust 编写的原生单文件程序，自带 platform-tools 与 scrcpy 等随包工具，下载后双击即可运行，无需安装 .NET 或其他运行时。" },
  { q: "安装包有多大？在哪里下载？", a: "1.0.15 正式版是单文件 exe，约 35.5 MB，已内置 platform-tools 与 scrcpy 投屏包。安装包统一在 QQ 群【Kun awa Client qwq】文件区分发，群文件过期时请看群公告里的最新链接。" },
  { q: "支持哪些设备？", a: "分两条芯片线：高通机型走 Fastboot / EDL，常见品牌包括 OPPO、OnePlus、realme、小米、vivo、iQOO、三星等；联发科机型走 MTK BROM 通道。实际能否刷写取决于机型固件与解锁状态。" },
  { q: "支持联发科（MTK）机型吗？", a: "支持。MTK 页负责设备发现、BROM 握手、preloader / DA 选择与 scatter 解析，支持分区表可视化展示，以及勾选读写、擦除和设备 GPT 读取。" },
  { q: "EDL 提示需要授权 / 签名怎么办？", a: "内置兼容签名仅适用于骁龙 888 及更早的小米 / 红米机型。888 之后的新芯片与未知芯片不会盲目尝试内置签名，会直接提示需要自定义签名：到客户端「设置 → VIP 签名」选择「小米 · 自定义签名」并粘贴对应机型的签名后重试，或改用对应的云端引导。" },
  { q: "EDL 模式是什么？", a: "EDL（Emergency Download）是高通芯片的紧急下载模式，设备管理器中显示为 9008 端口，用于深度刷机与救砖。联发科对应的底层通道是 BROM。" },
  { q: "命令行页能做什么？", a: "它是一个 ADB / Fastboot 指令台：常用指令有可视化入口，也可直接输入原始命令，输出原样回显，适合排查设备状态或执行工具里没做成按钮的操作。" },
  { q: "云端驱动是什么？", a: "把常用的 USB / ADB / Fastboot / 联发科驱动集中在一处下载安装，避免装机时到处找驱动；驱动包由服务器统一分发，打开即可取用。" },
  { q: "2027 新岁界面可以调整吗？", a: "可以。1.0.15 正式版默认采用 2027 新岁雅致风界面：在「设置 → 外观」中可以切换浅色 / 深色、主题色与界面字体，也可以按需关闭新岁装饰元素。" },
  { q: "账号在哪里注册？", a: "在控制台首页即可注册，注册需要填写邮箱并输入邮件验证码；登录邮件通知可在注册时自行选择是否开启。" },
  { q: "刷机记录在哪里看？", a: "控制台的「刷机记录」页，登录后即可查看自己的操作历史。记录由 1.0.0 Rust 客户端在每次刷机或擦除后自动上传，与账号绑定，换设备登录也能查到。" },
  { q: "为什么刷机记录只来自 Rust 客户端？", a: "刷机记录的上报链路从 1.0.0 起内置在 Rust 客户端中；旧版 C++（4.x）客户端没有上报点。服务端也做了硬闸门——非 Rust 来源的上报一律拒收，保证表里的每一条都来自行为一致、可信的那条链路。" },
  { q: "订阅怎么开通、怎么续费？", a: "在控制台「订阅」页或客户端订阅窗口选择月度（¥28 / 30 天）或年度（¥128 / 365 天）套餐，跳转爱发电付款即可。付款留言填写登录用户名或已绑定的爱发电昵称会自动到账；到期前续费会自动叠加时长。已付款未自动到账时，可填写爱发电订单号认领，也支持兑换码开通。" },
  { q: "刷机有风险吗？", a: "有风险。刷机可能导致数据丢失或设备无法开机，操作前请务必备份重要数据，并自行承担相应后果。本工具仅供学习交流使用。" },
];

/** 刷机记录区块的四格说明（官网用）。
 *  🔴 2026-12-12：**刷机记录只支持 Rust 客户端**——上报链路只在 Rust 版客户端里实现，
 *     C++ 客户端不上报，服务端也做硬闸门拒收非 Rust 来源。文案必须说清楚这件事，
 *     否则用户会以为「记录丢了」。 */
export const FLASH_FEATURES = [
  { tag: "自动上报", title: "刷完就记，不用手动填", desc: "1.0.0 Rust 客户端在每次刷机或擦除结束后自动把操作上报到云端，不打断刷机流程，也不会因为网络问题弹窗打扰你。" },
  { tag: "账号绑定", title: "跟账号走，换设备也能查", desc: "记录与登录账号绑定。在手机 A 上刷的机，换到电脑 B 登录同一个账号，历史一样能翻出来。" },
  { tag: "可回溯", title: "谁、什么时候、哪台设备", desc: "每条记录包含动作、设备标识、涉及分区、成功与否与耗时，失败时还会留下失败原因摘要。" },
  { tag: "仅 Rust", title: "只收 Rust 客户端的上报", desc: "服务端是硬闸门：非 Rust 来源的上报一律拒收。所以记录表里的每一条都来自同一条行为一致、可信的链路。" },
];

export interface VersionInfo {
  version: string;
  buildDate: string;
  changelog: string;
  downloadUrl: string;
  forceUpdate: boolean;
}

export const FALLBACK_VERSION: VersionInfo = {
  version: "1.0.15",
  buildDate: "2026-12-29",
  changelog: "KunClient 1.0.15 更新说明\n\n本次更新：\n· 小米线刷（Fastboot 模式）新增三个勾选项：保数据 / 清除检测代码 / 回锁。\n· 保数据：改用线刷包里的 flash_all_except_data_storage.bat（保留所有数据脚本）；包内没有这个脚本会直接提示，不会退回会清数据的全刷。\n· 清除检测代码（默认勾选）：解析脚本前先去掉机型校验、防回滚校验、crclist 校验和失败中止守卫，只保留刷写命令；取消勾选则按官方脚本原样执行。\n· 回锁：优先用包内的 flash_all_lock 脚本，刷写全部成功后执行 fastboot flashing lock；包内没有回锁脚本也会在刷完后单独回锁。\n· 刷写成功后按顺序执行：切槽（脚本里的 set_active）→ 回锁（若勾选）→ 自动重启（若勾选）；任一步失败会在状态里标出。\n· 解析日志会写明用的是哪个脚本、清除了多少处检测代码与失败中止守卫。",
  downloadUrl: FALLBACK_DOWNLOAD,
  forceUpdate: false,
};

/* ==========================================================================
   对外口径（公测免费 / 正式收费）——由控制台「官网展示」开关决定
   官网首页运行时拉 /api/site/info，所以管理员切换后刷新即生效，
   不需要重新构建/部署本站；这里的 FALLBACK_SITE 只在接口不可达时兜底。
   ========================================================================== */

// 2026-10-20：付费下线，站点只剩「公测中」与「完全免费」两档。
export type SiteStage = "beta" | "free";

export interface SiteInfo {
  stage: SiteStage;
  freeNow: boolean;
  paidMode: boolean;
  vipRequired: boolean;
  trialDays: number;
  priceNote: string;
  version: string;
  /** 官网是否开放下载（控制台「运营 › 官网展示 › 官网下载」开关）。
   *  关掉后官网收起下载区、首屏下载按钮与全部版本号 —— 用于内测期 / 暂不发版。 */
  downloadEnabled: boolean;
}

export const FALLBACK_SITE: SiteInfo = {
  stage: "free",
  freeNow: true,
  paidMode: false,
  vipRequired: false,
  trialDays: 0,
  priceNote: "",
  version: FALLBACK_VERSION.version,
  // 静态兜底默认「开放下载」（v3.0.0：正式发版）；接口一回来仍以服务端 /api/site/info 为准。
  downloadEnabled: true,
};

/** 官网下载关闭时的对外文案（控制台「运营 › 官网展示 › 官网下载」关掉后显示这两句）。 */
export const DOWNLOAD_CLOSED_TITLE = "内测中";
export const DOWNLOAD_CLOSED_DESC =
  "当前为内测阶段，暂不开放下载；开放时间请关注控制台公告。";

/** 收费口径说明 —— 2026-12-18 订阅制：设备与刷机功能需要有效订阅后使用。 */
const CHARGE_NOTE = "KunClient 采用订阅制：登录账号并开通订阅后可解锁全部设备与刷机功能；";

/** 订阅阶段文案 —— 官网首页运行时拉 /api/site/info；接口的 stage 字段暂时仍回传 free，
 *  但产品已切换为订阅制，因此两档统一使用订阅口径（价格由「订阅方案」区实时拉取）。 */
const STAGE_COPY: Record<SiteStage, {
  pill: string;        // Hero 徽标「当前版本 vX · ___」
  license: string;     // 技术规格「使用许可」
  statsLabel: string;  // 数据带第 4 项
  faqQ: string;
  faqA: string;
}> = {
  beta: {
    pill: "订阅版",
    license: "订阅制 · 月度 / 年度订阅",
    statsLabel: "订阅解锁全部功能",
    faqQ: "KunClient 怎么收费？",
    faqA: "按订阅制收费：月度订阅 ¥28 / 30 天，年度订阅 ¥128 / 365 天，在控制台「订阅」页或客户端订阅窗口通过爱发电开通。" + CHARGE_NOTE,
  },
  free: {
    pill: "订阅版",
    license: "订阅制 · 月度 / 年度订阅",
    statsLabel: "订阅解锁全部功能",
    faqQ: "KunClient 怎么收费？",
    faqA: "按订阅制收费：月度订阅 ¥28 / 30 天，年度订阅 ¥128 / 365 天，在控制台「订阅」页或客户端订阅窗口通过爱发电开通。" + CHARGE_NOTE,
  },
};

/** 订阅套餐（/api/v2/subscription/plans 不可达时的兜底，也是页面首屏的初始值）。 */
export interface SubPlan {
  code: string;
  name: string;
  priceCents: number;
  durationDays: number;
  badge: string;
  afdianUrl: string;
}

export const FALLBACK_PLANS: SubPlan[] = [
  {
    code: "monthly",
    name: "月度订阅",
    priceCents: 2800,
    durationDays: 30,
    badge: "",
    afdianUrl: "https://afdian.com/item/15c370d8fad111f19c4a525400c8052f",
  },
  {
    code: "yearly",
    name: "年度订阅",
    priceCents: 12800,
    durationDays: 365,
    badge: "推荐",
    afdianUrl: "https://afdian.com/item/f0747b86db6011f1be6b52540025c377",
  },
];

export function stageCopy(site: SiteInfo) {
  return STAGE_COPY[site.stage] ?? STAGE_COPY.beta;
}

/** 常见问题里与收费相关的条目按阶段生成，跟 Hero / 规格表保持同一口径。
 *  2026-10-20：付费体系下线，不再生成「会员 / 卡密怎么获取」那一条。 */
export function stageFaqs(site: SiteInfo): { q: string; a: string }[] {
  const c = stageCopy(site);
  return [{ q: c.faqQ, a: c.faqA }];
}
