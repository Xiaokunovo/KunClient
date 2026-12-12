// 站点与接口配置。默认使用同源相对路径（官网由 server.js 同源托管），
// 换域名（IP / kunflashtool.com）都无需改动；
// 如需指向独立后端或调试环境，可在构建时用环境变量覆盖（next.config 静态导出会在构建期内联）：
//   NEXT_PUBLIC_API_BASE / NEXT_PUBLIC_CONSOLE_URL / NEXT_PUBLIC_ADMIN_URL / NEXT_PUBLIC_ADMIN_EMAIL
export const API_BASE = process.env.NEXT_PUBLIC_API_BASE ?? "";

export const CONSOLE_URL = process.env.NEXT_PUBLIC_CONSOLE_URL ?? "/console/";
export const ADMIN_URL = process.env.NEXT_PUBLIC_ADMIN_URL ?? "/admin/";
// 对外联系邮箱（法务文档、页脚「邮箱联系」都用它）。
// 注意：它**不**等于服务端 config 的 admin_email（那是收信/发通知用的机器邮箱），
// 用户明确要求对外展示只暴露下面这个 QQ 邮箱，别擅自"统一"成 admin_email。
export const ADMIN_EMAIL = process.env.NEXT_PUBLIC_ADMIN_EMAIL ?? "2089449185@qq.com";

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
  { href: "#faq", label: "免费版" },
  { href: "/terms", label: "用户协议" },
  { href: "/privacy", label: "隐私政策" },
  { href: "/disclaimer", label: "免责声明" },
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
      /api/app/limits 实时渲染（见 components/Pillars.tsx）：控制台里迁移 / 取消
      功能归属后，官网刷新即同步，不需要重新构建部署。
   ========================================================================== */

/** 「能力速览」六格。编号、协议名、一句话说明 —— 只讲这台工具真正做的事。
 *  完整能力面见下面的 MODULES（由 /api/app/limits 实时下发）。 */
export const CAPS = [
  { no: "01", proto: "EDL 9008", title: "救砖级底层写入", desc: "绕过系统直接对 UFS / eMMC 写分区，连 Fastboot 都进不去的机器也能拉回来。" },
  { no: "02", proto: "FASTBOOT", title: "槽位识别与快刷", desc: "自动识别 A/B 槽位与当前活动槽，boot / dtbo / vbmeta 按槽位写入。" },
  { no: "03", proto: "MTK BROM", title: "联发科刷写通道", desc: "BROM 握手与 DA 高速通道，解析 scatter，下载、读回、擦除分区。" },
  { no: "04", proto: "GPT / LUN", title: "按分区勾选即刷", desc: "逐 LUN 解析分区表，可搜索、可分组勾选，只动你选中的那几个。" },
  { no: "05", proto: "OFP / OPS", title: "欧加线刷固件", desc: "直接解析厂商 OFP / OPS 包，不必先手工转成 rawprogram 再刷。" },
  { no: "06", proto: "SCRCPY", title: "投屏与键鼠接管", desc: "内置 scrcpy，刷机前后都能在电脑上直接操作设备、看进度。" },
];

/** 功能 key → 「能力全景」卡片里的一行文案。
 *  键必须是服务端 FEATURE_CATALOG 里真实存在的 key；卡片由 Pillars.tsx 按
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
  'mtk.flash': 'MTK · BROM 握手与 scatter 刷写',
  // 模块2 读取与备份
  'edl.readtable': '分区表 · 按 LUN 分组读取，可搜索',
  'edl.backup': '分区回读 · 导出为镜像文件',
  'payload.extract': 'Payload · 超级镜像分区提取',
  'mtk.read': 'MTK · BROM 直读分区',
  // 模块3 专项与工具
  'android.tools': '安卓工具 · OFP / OPS / Super 处理',
  'mirror.scrcpy': '投屏 · scrcpy 键鼠接管',
  'app.manage': '应用管理 · 卸载 / 冻结 / 备份 APK',
  'file.transfer': '文件传输 · 拖放与批量安装',
  'cmd.shell': '命令行 · ADB 与 Fastboot 指令台',
  'driver.cloud': '云端驱动 · USB / ADB / MTK 驱动下载',
};

/** 三块模块的静态回落版（仅 /api/app/limits 拉不到时使用）。
 *  🔴 必须与 FEATURE_HINTS + 服务端默认归属保持一致：Pillars.tsx 优先渲染实时配置，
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
      'MTK · BROM 握手与 scatter 刷写',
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
      'MTK · BROM 直读分区',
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
    desc: "QQ 群【Kun awa Client qwq】文件区就是最新安装包，直接下载安装即用（完整版含 platform-tools 与 scrcpy 投屏包）。遇到群文件过期请看群公告里的最新链接。",
  },
  {
    title: "注册并登录",
    desc: "在控制台用邮箱注册（需邮件验证码），回到程序登录即可开始。账号同时管理密钥与使用记录。",
  },
  {
    title: "连接设备",
    desc: "数据线连接手机，程序自动判断它处在 ADB、Fastboot 还是 EDL 9008；联发科机型走 BROM 通道。读分区表、勾选分区、写入并复位。",
  },
];

export const SPECS = [
  { label: "支持系统", value: "Windows 10 / 11 64 位" },
  { label: "程序大小", value: "单文件约 27 MB · 完整安装包约 51 MB" },
  { label: "当前版本", value: "", isVersion: true },
  { label: "芯片支持", value: "高通 Qualcomm · 联发科 MTK" },
  { label: "设备模式", value: "ADB · Fastboot · EDL 9008 · MTK BROM" },
  // 「使用许可」不写在这里：它随控制台的公测/收费开关变化，由 Specs 组件按阶段追加
];

export const FAQ = [
  { q: "需要安装额外的运行环境吗？", a: "不需要。自 2.0.0 起 KunClient 为原生单文件程序，下载后双击即可运行，无需安装 .NET 或其他运行时。" },
  { q: "文件太大，有没有更小的下载？", a: "有。QQ 群【Kun awa Client qwq】文件区会同步发布最新安装包；嫌体积大可以下载 7z 压缩包，内容与安装版一致，解压即用。" },
  { q: "支持哪些设备？", a: "分两条芯片线：高通机型走 Fastboot / EDL，常见品牌包括 OPPO、OnePlus、realme、小米、vivo、iQOO、三星等；联发科机型走 MTK BROM 通道。实际能否刷写取决于机型固件与解锁状态。" },
  { q: "支持联发科（MTK）机型吗？", a: "支持。MTK 页负责设备发现、BROM 握手与 scatter 解析，已打通 DA 高速通道，可直接下载、读回与擦除分区。" },
  { q: "EDL 模式是什么？", a: "EDL（Emergency Download）是高通芯片的紧急下载模式，设备管理器中显示为 9008 端口，用于深度刷机与救砖。联发科对应的底层通道是 BROM。" },
  { q: "命令行页能做什么？", a: "它是一个 ADB / Fastboot 指令台：常用指令有可视化入口，也可直接输入原始命令，输出原样回显，适合排查设备状态或执行工具里没做成按钮的操作。" },
  { q: "云端驱动是什么？", a: "把常用的 USB / ADB / Fastboot / 联发科驱动集中在一处下载安装，避免装机时到处找驱动；驱动包由服务器统一分发，打开即可取用。" },
  { q: "账号在哪里注册？", a: "在控制台首页即可注册，注册需要填写邮箱并输入邮件验证码；登录邮件通知可在注册时自行选择是否开启。" },
  { q: "刷机记录在哪里看？", a: "控制台的「刷机记录」页，登录后即可查看自己的操作历史。记录由 Rust 客户端在每次刷机或擦除后自动上传，与账号绑定，换设备登录也能查到。" },
  { q: "为什么刷机记录只有 Rust 客户端有？", a: "刷机记录的上报链路目前只在 Rust 版客户端中实现，C++ 版客户端不上报。服务端也做了硬闸门——非 Rust 来源的上报一律拒收，保证表里的每一条都来自行为一致、可信的那条链路。" },
  { q: "KunClient 需要订阅吗？", a: "不需要。KunClient 是免费版：登录账号后全部功能即可使用，没有会员等级、卡密、付费墙或每日次数限制。" },
  { q: "刷机有风险吗？", a: "有风险。刷机可能导致数据丢失或设备无法开机，操作前请务必备份重要数据，并自行承担相应后果。本工具仅供学习交流使用。" },
];

/** 刷机记录区块的四格说明（官网用）。
 *  🔴 2026-12-12：**刷机记录只支持 Rust 客户端**——上报链路只在 Rust 版客户端里实现，
 *     C++ 客户端不上报，服务端也做硬闸门拒收非 Rust 来源。文案必须说清楚这件事，
 *     否则用户会以为「记录丢了」。 */
export const FLASH_FEATURES = [
  { tag: "自动上报", title: "刷完就记，不用手动填", desc: "Rust 客户端在每次刷机或擦除结束后自动把操作上报到云端，不打断刷机流程，也不会因为网络问题弹窗打扰你。" },
  { tag: "账号绑定", title: "跟账号走，换设备也能查", desc: "记录与登录账号绑定。在手机 A 上刷的机，换到电脑 B 登录同一个账号，历史上一样能翻出来。" },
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
  version: "3.1.8",
  buildDate: "2026-11-29",
  changelog: "本次更新（3.1.8，2026-11-29）：GPT 补丁 CRC 真正落地\n\n【修复】\n· 刷机包里的 CRC32 补丁不再被跳过，刷完 GPT 校验真正有效\n· start_sector 写成 \"5.\" 这类尾点形式不再被误判为解析失败\n\n【改进】\n· 被跳过的补丁现在逐条显示原因（文件名 + 分区号 + 表达式）\n· 刷机结果区分「普通补丁」与「设备侧 CRC32 补丁」的条数\n\n【已知问题】\n· 本版为代码 + 单元测试 + 真实固件解析验证，未做新的真机刷写回归",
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

/** 收费口径说明 —— 与控制台/客户端关于页的「关于收费」保持一字不差，避免三端口径打架 */
// 2026-12-04：免费版，全部功能对登录账号开放，不再有订阅/付费口径。
const CHARGE_NOTE = "KunClient 为免费版：全部功能开放，没有内购、卡密、订阅或一次性付费项目；";

/** 免费版阶段文案 —— 官网首页运行时拉 /api/site/info；这里的 STAGE_COPY 只在接口不可达时兜底。 */
const STAGE_COPY: Record<SiteStage, {
  pill: string;        // Hero 徽标「当前版本 vX · ___」
  license: string;     // 技术规格「使用许可」
  statsLabel: string;  // 数据带第 4 项
  faqQ: string;
  faqA: string;
}> = {
  beta: {
    pill: "免费版",
    license: "免费版",
    statsLabel: "全部功能免费开放",
    faqQ: "KunClient 收费吗？",
    faqA: "完全免费：登录账号后全部功能开放，没有卡密、订阅或每日次数限制。" + CHARGE_NOTE,
  },
  free: {
    pill: "免费版",
    license: "免费版",
    statsLabel: "全部功能免费开放",
    faqQ: "KunClient 需要订阅吗？",
    faqA: "不需要。全部功能免费开放：没有会员等级、卡密、付费墙或每日次数限制，登录账号即可使用。" + CHARGE_NOTE,
  },
};

export function stageCopy(site: SiteInfo) {
  return STAGE_COPY[site.stage] ?? STAGE_COPY.beta;
}

/** 常见问题里与收费相关的条目按阶段生成，跟 Hero / 规格表保持同一口径。
 *  2026-10-20：付费体系下线，不再生成「会员 / 卡密怎么获取」那一条。 */
export function stageFaqs(site: SiteInfo): { q: string; a: string }[] {
  const c = stageCopy(site);
  return [{ q: c.faqQ, a: c.faqA }];
}
