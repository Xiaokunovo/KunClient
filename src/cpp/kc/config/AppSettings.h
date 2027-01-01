#pragma once

#include <QString>

namespace kc {

// 应用设置模型（JSON 持久化）。
//
// 设置文件必须放在**不被退出清理删除**的状态目录里（见 AppStatePaths 注释）：
// %LOCALAPPDATA%\KunClient 整个目录会在关闭工具时被删掉，
// 而 settings.json 里的 legalAcceptedVersion 一旦丢失，每次启动都会重新弹合规条款。
class AppSettings
{
public:
    // 单例：首次访问时从 AppStatePaths::FindExisting("settings.json") 加载并迁移。
    static AppSettings& current();

    QString backgroundImagePath;
    QString backgroundAnimation = QStringLiteral("KenBurns");
    double backgroundOpacity = 0.35;

    // 背景「真实模糊」强度（像素半径，0 = 不模糊）。玻璃面板的磨砂感来自它：
    // 壁纸先被这支效果模糊，再透过半透明面板露出来。视频 / GIF 背景逐帧变，
    // 逐帧重模糊是纯浪费，一律自动降级为不模糊；软件渲染同样跳过。
    double backgroundBlur = 24;

    // 背景显示方式：Fill = 等比放大裁剪铺满窗口（默认，无留白）；
    // Uniform = 等比完整显示（可能留空）；Stretch = 拉伸填满（可能变形）。
    // 默认 cover：留边（contain）在桌面窗口里几乎必然露底，看着像没铺满。
    QString backgroundFit = QStringLiteral("UniformToFill");

    // 卡片界面不透明度（1.0 = 不透明，越小越透出动态背景）。
    double cardOpacity = 0.86;

    // 界面整体透明度（全局，0 = 完全不透明，1 = 全透明完全透出背景）。
    // 默认 1.0（页面不再盖白底）：之前默认 0.38 会在所有页面上糊一层 62% 不透明的白，
    // 把动态背景整个挡住——用户反馈的「页面上层那层白色」就是它。
    double uiTransparency = 1.0;

    // 配置结构版本。< 2 表示这份配置产生在「页面默认盖一层白底」的年代，升级时撤掉那层白底。
    // 默认值必须是 1 而不是 2：老配置文件里根本没有这个字段，反序列化时初始值会生效——
    // 写成 2 的话老配置会被误判成「已升级」，迁移直接跳过。
    int settingsVersion = 1;

    // 上次选引导程序用过的目录，下次打开选择器直接落在这里。
    QString lastLoaderDir;

    // 侧栏显示形态："expanded"（默认：图标 + 文字）或 "collapsed"（仅图标）。
    QString sidebarMode = QStringLiteral("expanded");

    // ── 灵动岛（2026-10-18，2026-11-07 起仅为兼容读取容错）─────────────────
    //  简化工具版重设计后动态岛整体移除，这七项**没有任何代码再读它们**；
    //  仅为读入老配置/老主题包保留（见 AppSettings.cpp 的读取容错与 ThemePack）。
    //  默认值不再代表任何「当前外观」。

    // 岛体配色：ink（纯黑，iOS 原味）/ accent（跟随主题强调色）/ glass（深色玻璃）。
    QString islandTheme = QStringLiteral("ink");
    // 展开面板圆角（px）。折叠态永远是胶囊（= 高度的一半），这一项只管展开态。
    int islandRadius = 26;
    // 折叠态那一行显示什么：auto（进度 > 连接 > 设备 > 就绪）/ device / page / clock。
    QString islandCollapsed = QStringLiteral("auto");
    // 显示方式：always（常驻）/ hover（鼠标移上去才浮现）/ hidden（完全隐藏）。
    QString islandVisibility = QStringLiteral("always");
    // 展开时是否把底下页面压暗（默认开，iOS 同款）。
    bool islandDim = true;
    // 展开面板列数：4（紧凑，行数变多）/ 6（标准）/ 8（宽，适合大屏）。
    int islandColumns = 6;
    // 动效精简：关掉卡片错峰淡入、展开时长从 340ms 收到 180ms（低配机 / 嫌晃眼）。
    bool islandLiteMotion = false;

    // ── 强调色（2026-10-24）────────────────────────────────────────────
    //  #RRGGBB。空串 = 用主题内置的 #0A84FF。
    //  只影响「强调色系列」（按钮 / 进度条 / 选中态 / 链接 / 焦点框），
    //  不碰语义色（成功绿 / 警告黄 / 危险红）—— 那三个换了会误导用户。
    QString accentColor;
    // ── 界面字体（2026-11-16）─────────────────────────────────────────
    //  用户自选的本地字体文件（.ttf / .otf / .ttc）。空 = 系统默认。
    //  只影响界面文字；命令行 / 日志等 monospace 区块仍走各自的等宽族。
    QString fontFilePath;

    // ── 云端更新通道（2026-12-17）────────────────────────────────────────
    //  默认 false：只接收正式版推送；true 时检查更新请求显式携带 channel=beta。
    //  服务端只在客户端主动勾选后才下发 Beta 版本，不再按版本号自动推送。
    bool receiveBetaUpdates = false;

    // ── 液态玻璃（iOS 26 材质，2026-10-23 → 2026-11-07 起仅为兼容读取容错）──
    //  简化工具版重设计后，玻璃材质机制整体移除（%GLASS_*% 占位符与
    //  expandGlassAlpha 已删除）；这些字段只为读入老配置/老主题包保留
    //  （GlassSettings.cpp 负责迁移），**产品里没有任何代码再读它们**。
    //  出厂值不要再当「当前材质」宣传。
    //
    //  为什么要让用户调：不同壁纸下「好看」的玻璃参数差很多 —— 深色照片墙要
    //  高浓度低磨砂（否则糊成一片灰），浅色纯色墙要低浓度高折射（否则看不出
    //  材质）。出厂只给一档「标准」，等于把一半用户的观感牺牲掉了。
    //
    //  glassPreset 只是「一键改这五项」的快捷方式：crystal（清透）/ standard
    //  （标准）/ frosted（磨砂）/ minimal（极简）。用户拖过任意滑条后变成 custom。
    QString glassPreset = QStringLiteral("standard");
    /// 染色浓度 0~1：越小越透。
    double glassTint = 0.58;
    /// 磨砂半径（px）：0 = 完全清晰（只靠折射），48 = 糊成色块。
    double glassFrost = 22.0;
    /// 边缘折射强度 0~1：iOS 液态玻璃的灵魂，0 = 关掉退回普通磨砂。
    double glassRefraction = 0.55;
    /// 色散强度 0~1：边缘的彩虹边。
    double glassDispersion = 0.35;
    /// 高光 / 收边强度倍率 0~1.6。
    double glassHighlight = 1.0;

    // ── FDL 通道（原小米 EDL；流程里的 fastboot 命令，改完记住） ──
    // 这些都是**用户可编辑**的命令，不是写死的机型方案：各机型 bootloader 的命令支持度
    // 不一样，默认值只是占位，用户改过之后以他的为准。
    QString xiaomiEdlReadCommand = QStringLiteral("getvar token");

    // 已废弃，不再被读取。原来表示「blob 与 sig 的拼接顺序」，但实机确认 stage 的文件里
    // 只有 sig、不含 blob，也就没有顺序可言。键保留只是为了让老 settings.json 少一个
    // 「找不到的字段」，改成什么都无效。
    int xiaomiEdlPackOrder = 0;

    QString xiaomiEdlWriteCommand = QStringLiteral("stage");
    QString xiaomiEdlEdlCommand = QStringLiteral("oem edl");

    // 用户已同意的法务文本版本。小于当前版本就在启动时强制重新阅读并同意。
    // 默认 0 = 从未同意过（老配置文件没有该字段，反序列化后就是这个初始值）。
    int legalAcceptedVersion = 0;

    // ── 环境安全检测（2026-10-24 立项）─────────────────────────────────────
    //  🔴 默认**关闭**（2026-11-17 起）：这是账号风控的一环，但它在后台静默
    //  读取进程名 / 系统 CA 证书 / 代理注册表并匿名上报，此前没有任何用户可见
    //  披露。按 PIPL 口径，收集个人信息必须单独同意 —— 现在给它一个显式开关
    //  （设置页「诊断与日志」），默认不启动任何检测与上报；用户主动打开才生效
    //  （需重启）。关掉后不再检测、不再上报、不起复检定时器。
    //  老配置（settingsVersion < 4）显式写过 envCheckEnabled=true 的一律不再沿用，
    //  见 migrate() 的 v4 迁移。
    bool envCheckEnabled = false;

    // ── 刷机引擎（2026-10-18，对齐 TMFTool 的「COM 速率 / 线程核心 / 兼容模式」）──
    //  MTK BROM 走串口，波特率是可调的：默认 115200，部分机型在 921600 下握手更快。
    //  ⚠️ 高通 EDL 走 USB bulk，qcusbser 忽略波特率 —— 这一项只对 MTK 生效。
    int engineMtkBaud = 115200;
    // 工作线程上限：0 = 自动（QThread::idealThreadCount，最少 2）。
    // 影响所有走 QThreadPool 的任务（校验、下载、OEM 工具），不影响刷写本身。
    int engineThreads = 0;
    // 兼容模式：牺牲速度换容错 —— EDL 每次 program 的分片从 64 MB 收到 8 MB
    // （每片一次 XML 往返 + ACK，劣质线材/老固件下更不容易断流），
    // MTK 每个传输包之间插 3 ms 间隔（老 BROM 处理不过来会丢包）。
    bool engineCompatMode = false;

    // ── EDL 引擎优化（2026-11 批次1）────────────────────────────────────
    /// erase 哨兵回读等待基值 ms（可配置 80~500ms，默认 350ms）。
    /// UFS UNMAP 是异步的：等得太短会把「尚未落地」误判成「假擦除」（擦除报错但
    /// 设备其实已经擦了）。想更快可手动调小，代价是慢盘上偶发 NotLanded。
    int edlEraseSentinelWaitMs = 350;
    /// flashXml 写完后自动校验：off / sample / full。默认 sample（抽样）。
    QString edlPostFlashVerify = QStringLiteral("sample");
    /// 上次成功连接模式（firehose / sahara），用于一键化跳过探测等待。
    QString edlLastConnectMode;

    // ── iOS 玩法六项（2026-10-29）────────────────────────────────────────
    //  用户口径「最近苹果新的系统加了好多好玩的，你加进工具里」。这六项全部
    //  是纯本地 UI 能力，不碰刷机逻辑，也不依赖服务器。
    //  默认值 = 「老用户升级后观感不变」：悬浮球关、待机自动进入关、专注模式关。

    /// 辅助触控悬浮球（iOS AssistiveTouch）。默认关 —— 它是常驻浮层，
    /// 对不想要的人来说就是一块挡视线的膏药，必须让用户自己打开。
    bool assistiveTouch = false;
    /// 待机模式（StandBy）：无操作 N 秒后自动进入整屏大时钟。
    /// 0 = 从不自动进入（仍可从辅助触控 / 控制中心手动打开）。
    int standbyIdleSeconds = 0;
    /// 专注模式「刷机模式」：开启后只显示刷机相关页面。
    /// 为什么叫刷机模式：刷机时最怕分心点到别的页、或一条横幅盖住进度。
    bool focusFlashMode = false;
    /// 主屏小组件：主屏网格上方那一排「设备状态 / 最近刷机 / 时钟」卡片。
    bool consoleWidgets = true;
    /// 刷机前自动备份（2026-10-31）：开始写入 / 擦除前把 GPT + 关键分区读一份。
    /// 默认**开** —— 这功能的价值就是「用户不需要记得手动备份」。
    bool preFlashBackup = true;

    // ── 彩蛋（2026-11-14，趣味六件套）────────────────────────────────────
    /// 刷机成功庆祝（彩带粒子 + 提示音）。默认**开** —— 这是这套趣味功能的
    /// 核心反馈；不想要的人可以在设置页关掉，关掉后 celebrate() 零开销。
    bool flashCelebration = true;
    /// 状态栏宠物「阿鲲」。默认**开** —— 就占状态栏最右边一格。
    bool petEnabled = true;

    /// EDL 每次 program 命令的最大分片字节数（兼容模式 8 MB，正常 64 MB）。
    [[nodiscard]] quint64 edlSliceBytes() const;
    /// 生效的工作线程数（0 配置 → 自动）。
    [[nodiscard]] int effectiveThreads() const;
    /// MTK 每个传输包之间的间隔（兼容模式 3 ms，正常 0）。
    [[nodiscard]] int mtkPacketDelayMs() const;
    /// 把「线程核心」应用到全局线程池。启动时与设置变更时各调一次。
    void applyRuntime() const;

    // 写 JSON 到 AppStatePaths::Combine("settings.json")（缩进格式）。
    void save() const;

    // 老配置升级（见实现内的迁移注释）。加载时自动调用。
    void migrate();

    // 返回背景文件的真实路径，并在路径失效时尝试自愈（按名称相似度在同目录找改名后的文件）。
    QString resolveBackgroundPath();

    // 背景路径是否配置了、但实际文件已找不到（用于在设置界面给出明确提示）。
    bool backgroundMissing() const;

    // 基于最长公共子序列的名称相似度（0~1）。
    static double similarity(const QString& a, const QString& b);

    // 重新读盘加载（单例 `current()` 只加载一次，测试/CLI 需要每次拿到真实最新值）。
    // 只供 headless/测试/诊断场景使用——UI 一律走 `current()`。
    static AppSettings load();

private:
    AppSettings() = default;
};

} // namespace kc
