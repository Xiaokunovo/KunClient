/* ==========================================================================
   KunClient · Quiet Workbench「紧凑版」原型交互（2026-12-21）
   --------------------------------------------------------------------------
   设计原则：
   · 单一状态对象 state + 显式 render 函数；任何操作都立刻写 state 再渲染，
     选中引导、切模式、勾分区、刷写进度、日志都会实时更新（不靠延时假状态）。
   · 进度条只更新 transform: scaleX()（不触发重排）。
   · 所有按钮都有真实结果：跳转视图、改状态、写日志、弹轻提示。
   ========================================================================== */
(() => {
  'use strict';

  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
  const esc = (s) => String(s == null ? '' : s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

  const MONO = 'mono';

  /* ── 模式定义 ─────────────────────────────────────────────────────────── */
  const MODE_LIST = [
    { key: 'EDL', tab: 'EDL 9008', conn: 'EDL 9008', headConn: '已连接 · COM3', title: 'EDL 深刷 · 高通 9008', hasTable: true, readLabel: '读取分区表' },
    { key: 'FB', tab: 'Fastboot', conn: 'Fastboot', headConn: 'USB · Fastboot', title: '小米线刷 · Fastboot', hasTable: true, readLabel: '解析刷机包' },
    { key: 'Rec', tab: 'Recovery', conn: 'Recovery', headConn: 'USB · Recovery', title: 'Recovery 模式', hasTable: true, readLabel: '查找分区' },
    { key: 'FBD', tab: 'FastbootD', conn: 'FastbootD', headConn: 'USB · FastbootD', title: 'FastbootD 模式', hasTable: true, readLabel: '解析镜像' },
    { key: 'OS', tab: '系统', conn: 'ADB', headConn: 'USB · ADB 调试', title: '系统内模式 · ADB', hasTable: true, readLabel: '查找分区' },
    { key: 'MTK', tab: 'MTK', conn: 'BROM', headConn: 'USB · 联发科 BROM', title: 'MTK 联发科 · BROM', hasTable: false, readLabel: '读取分区表' },
  ];
  const MODE_MAP = Object.fromEntries(MODE_LIST.map((m) => [m.key, m]));

  /* ── 分区表（每个模式一套演示数据；空文件名 = 无同名镜像）────────────────── */
  const PART_DEFS = {
    EDL: [
      ['boot_a', 'boot.img', '64 MB', true],
      ['boot_b', 'boot.img', '64 MB', false],
      ['init_boot_a', 'init_boot.img', '8 MB', true],
      ['init_boot_b', 'init_boot.img', '8 MB', false],
      ['vendor_boot_a', 'vendor_boot.img', '96 MB', false],
      ['dtbo_a', 'dtbo.img', '24 MB', false],
      ['vbmeta_a', 'vbmeta.img', '16 MB', true],
      ['vbmeta_system_a', 'vbmeta_system.img', '16 MB', false],
      ['super', 'super.img', '7.8 GB', false],
      ['my_bigball', '', '—', false],
      ['modem_a', 'modem.img', '128 MB', false],
      ['persist', 'persist.img', '32 MB', false],
    ],
    FB: [
      ['boot', 'boot.img', '96 MB', true],
      ['init_boot', 'init_boot.img', '8 MB', true],
      ['vbmeta', 'vbmeta.img', '8 MB', true],
      ['dtbo', 'dtbo.img', '24 MB', false],
      ['vendor_boot', 'vendor_boot.img', '96 MB', false],
      ['system', 'system.img', '4.2 GB', false],
      ['vendor', 'vendor.img', '1.6 GB', false],
      ['recovery', 'recovery.img', '64 MB', false],
    ],
    Rec: [
      ['boot', 'boot.img', '96 MB', false],
      ['recovery', 'recovery.img', '64 MB', false],
      ['vbmeta', 'vbmeta.img', '8 MB', false],
      ['dtbo', 'dtbo.img', '24 MB', false],
      ['system', 'system.img', '4.2 GB', false],
    ],
    FBD: [
      ['system_a', 'system.img', '4.2 GB', false],
      ['vendor_a', 'vendor.img', '1.6 GB', false],
      ['product_a', 'product.img', '860 MB', false],
      ['boot_a', 'boot.img', '96 MB', true],
      ['init_boot_a', 'init_boot.img', '8 MB', true],
      ['vbmeta_a', 'vbmeta.img', '8 MB', true],
      ['dtbo_a', 'dtbo.img', '24 MB', false],
    ],
    OS: [
      ['boot_a', 'boot.img', '96 MB', true],
      ['init_boot_a', 'init_boot.img', '8 MB', true],
      ['vbmeta_a', 'vbmeta.img', '8 MB', true],
      ['dtbo_a', 'dtbo.img', '24 MB', false],
      ['system_a', 'system.img', '4.2 GB', false],
    ],
  };

  function buildRows(mode) {
    return (PART_DEFS[mode] || []).map(([name, file, size, checked]) => {
      const disabled = !file;
      return {
        name,
        file,
        size,
        checked: !disabled && !!checked,
        disabled,
        status: disabled ? '无镜像' : checked ? '待写入' : '已匹配',
        tone: disabled ? 'muted' : checked ? 'wait' : 'ok',
        flashed: false,
      };
    });
  }

  const toMB = (s) => {
    const m = /^([\d.]+)\s*(KB|MB|GB)$/i.exec(s || '');
    if (!m) return 0;
    const v = parseFloat(m[1]);
    const u = m[2].toUpperCase();
    return u === 'GB' ? v * 1024 : u === 'KB' ? v / 1024 : v;
  };
  const fmtMB = (mb) => (mb >= 1024 ? (mb / 1024).toFixed(1) + ' GB' : mb.toFixed(1) + ' MB');

  /* ── 菜单候选（选择… 按钮）────────────────────────────────────────────── */
  const MENUS = {
    programmer: [
      { label: 'OnePlus13 · prog_firehose_ddrd.elf', value: 'D:\\ROM\\OnePlus13\\prog_firehose_ddrd.elf' },
      { label: 'Xiaomi14 · prog_firehose_ddr.elf', value: 'D:\\ROM\\Xiaomi14\\prog_firehose_ddr.elf' },
    ],
    dir: [
      { label: 'OnePlus13_ColorOS15_A.52', value: 'D:\\ROM\\OnePlus13_ColorOS15_A.52' },
      { label: 'Xiaomi14_OS2.0.6', value: 'D:\\ROM\\Xiaomi14_OS2.0.6' },
    ],
    fbDir: [
      { label: 'Xiaomi14_OS2.0.6（含 flash_all.bat）', value: 'D:\\ROM\\Xiaomi14_OS2.0.6' },
      { label: 'houji_images（仅 *.img）', value: 'D:\\ROM\\houji_images' },
    ],
    recDir: [{ label: 'recovery_images', value: 'D:\\ROM\\recovery_images' }],
    fbdDir: [{ label: 'OTA_payload_extracted', value: 'D:\\ROM\\OTA_payload_extracted' }],
    osDir: [{ label: 'sdcard_download', value: 'D:\\ROM\\sdcard_download' }],
    mtkDa: [{ label: 'da_6989.bin', value: 'D:\\ROM\\MTK_6989\\da_6989.bin' }],
    mtkPreloader: [{ label: 'preloader_k6989v1_64.bin', value: 'D:\\ROM\\MTK_6989\\preloader_k6989v1_64.bin' }],
    mtkAuth: [{ label: 'auth_sv5.auth', value: 'D:\\ROM\\MTK_6989\\auth_sv5.auth' }],
    mtkDir: [{ label: 'MTK_6989_scatter', value: 'D:\\ROM\\MTK_6989' }],
    port: [
      { label: '自动识别 · COM3', value: 'COM3' },
      { label: 'COM12 · MTK USB Port', value: 'COM12' },
      { label: '自动识别（不指定端口）', value: 'auto' },
    ],
    storage: [
      { label: 'UFS', value: 'UFS' },
      { label: 'eMMC', value: 'eMMC' },
    ],
  };

  /* ── 云端引导库（选中即下载，进度实时回填引导文件框）──────────────────── */
  const LOADER_ITEMS = [
    { group: '官方内置', label: '官方：高通骁龙芯片（Qualcomm EDL）', value: 'official' },
    { group: '高通 9008', label: '联想 Y700 引导', sub: '骁龙 8 至尊版', value: 'lenovo-y700', steps: 9, file: '云端缓存\\loaders\\lenovo-y700\\prog_firehose_ddrd.elf' },
    { group: '高通 9008', label: '小米 14 引导', sub: 'houji · SM8650', value: 'mi14', steps: 9, file: '云端缓存\\loaders\\mi14\\prog_firehose_ddr.elf' },
    { group: '高通 9008', label: '一加 13 引导', sub: 'PJZ110 · SM8750', value: 'op13', steps: 9, file: '云端缓存\\loaders\\op13\\prog_firehose_ddrd.elf' },
    { group: 'MTK BROM', label: '天玑 9300 DA', sub: 'mt6989 · 通用', value: 'mtk-9300', steps: 6, file: '云端缓存\\loaders\\mtk-9300\\da_6989.bin' },
  ];

  /* ── 设备页数据 ───────────────────────────────────────────────────────── */
  const INFO_ROWS = [
    ['型号', 'OnePlus 13（PJZ110）'],
    ['系统版本', 'ColorOS 15.0.0.301 · Android 15'],
    ['安全补丁', '2026-11-01'],
    ['处理器', 'SM8750 · 8 核', true],
    ['运行内存', '16 GB'],
    ['存储空间', '512 GB · 已用 186 GB'],
    ['屏幕', '3168 × 1440 · 120 Hz'],
    ['电池', '6000 mAh · 86%'],
    ['序列号', 'a3f9c8e21b04', true],
    ['启动槽位', 'A · 已解锁（unlocked）'],
    ['Root', '未安装'],
  ];
  const DEVICE_ACTIONS = [
    { title: '重启到系统', desc: '通过 ADB 发送重启指令，正常进入桌面', cmd: 'reboot-system' },
    { title: '重启到 Fastboot', desc: '进入 bootloader，可刷写分区或解锁引导', cmd: 'reboot-fastboot' },
    { title: '重启到 Recovery', desc: '进入恢复模式，用于清除数据或安装更新', cmd: 'reboot-recovery' },
    { title: '屏幕投屏', desc: '在独立小窗中查看和控制手机画面', cmd: 'scrcpy-start' },
    { title: '安装 APK', desc: '选择本地安装包并安装到当前设备', cmd: 'install-apk' },
    { title: '截取屏幕', desc: '保存当前屏幕到电脑图片目录', cmd: 'screenshot' },
    { title: '发送文件到设备', desc: '推送文件到 /sdcard/Download', cmd: 'push-file' },
  ];

  /* ── 工具箱（两列分组清单，全部落到真实页面或命令）────────────────────── */
  const TOOLS = [
    {
      group: '刷机与固件',
      items: [
        { title: 'EDL 深刷（9008）', desc: '高通 Firehose 引导、读写分区与整包刷写', kind: 'mode', mode: 'EDL' },
        { title: '小米线刷（Fastboot）', desc: '解析 flash_all.bat / 镜像目录并按分区刷入', kind: 'mode', mode: 'FB' },
        { title: 'Recovery 模式', desc: '连接 Recovery 设备读取或擦除分区', kind: 'mode', mode: 'Rec' },
        { title: 'FastbootD 模式', desc: 'FastbootD 下解析 .img 镜像目录并刷入', kind: 'mode', mode: 'FBD' },
        { title: 'MTK 刷写（BROM）', desc: 'DA / Preloader 引导，解析 scatter 与只读读数', kind: 'mode', mode: 'MTK' },
      ],
    },
    {
      group: '设备与数据',
      items: [
        { title: '设备信息', desc: '检测当前设备并查看真实读数', kind: 'view', view: 'device' },
        { title: '读取存储信息', desc: '读取 UFS / eMMC 型号、容量与分区概况', kind: 'cmd', cmd: 'storage-info' },
        { title: '备份基带分区', desc: '把 modem / persist 等关键分区备份到资料目录', kind: 'cmd', cmd: 'baseband-backup' },
        { title: '刷机记录', desc: '本地与云端历史记录', kind: 'log', tab: 'local' },
        { title: '运行日志', desc: '实时操作日志与诊断信息', kind: 'log', tab: 'run' },
      ],
    },
    {
      group: '快捷操作',
      items: [
        { title: '重启到系统', desc: 'adb reboot，正常进入桌面', kind: 'cmd', cmd: 'reboot-system' },
        { title: '重启到 Fastboot', desc: '进入 bootloader，可刷写分区或解锁引导', kind: 'cmd', cmd: 'reboot-fastboot' },
        { title: '重启到 9008（EDL）', desc: '发送 adb reboot edl', kind: 'cmd', cmd: 'reboot-edl' },
        { title: 'MI 踢 EDL', desc: '小米机型从 Fastboot 进入 EDL', kind: 'cmd', cmd: 'kick-edl-mi' },
        { title: '安装 APK 文件', desc: '选择本地安装包并安装到当前设备', kind: 'cmd', cmd: 'install-apk' },
        { title: '快捷投屏', desc: '在独立小窗中查看并控制手机画面', kind: 'cmd', cmd: 'scrcpy-start' },
        { title: '生成 OCDT', desc: '按机型参数生成 OCDT 校验文件', kind: 'cmd', cmd: 'gen-ocdt' },
      ],
    },
    {
      group: '维护',
      items: [
        { title: '环境体检', desc: '检查 adb / fastboot / scrcpy 与串口是否就绪', kind: 'cmd', cmd: 'tools-check' },
        { title: '打开日志目录', desc: '定位 KunClientState 下的日志与配置', kind: 'cmd', cmd: 'open-logs-dir' },
        { title: '导出诊断', desc: '导出本机诊断包到桌面', kind: 'cmd', cmd: 'export-diag' },
        { title: '检查更新', desc: '检查 Beta 通道新版本', kind: 'cmd', cmd: 'update-check' },
      ],
    },
  ];

  /* ── 命令定义（快捷操作 / 高通 / MTK / 辅助 / 设备页共用）────────────────── */
  const CMD_DEFS = {
    'reboot-system': { log: ['ok', 'adb reboot → 已发送重启到系统'], toast: '已发送：重启到系统' },
    'reboot-fastboot': { log: ['ok', 'adb reboot bootloader → 已发送'], toast: '已发送：重启到 Fastboot' },
    'reboot-recovery': { log: ['ok', 'adb reboot recovery → 已发送'], toast: '已发送：重启到 Recovery' },
    'reboot-fastbootd': { log: ['ok', 'adb reboot fastboot → 已发送'], toast: '已发送：重启到 FastbootD' },
    'reboot-edl': { log: ['ok', 'adb reboot edl → 已发送'], toast: '已发送：重启到 9008（EDL）' },
    'kick-edl-mi': { log: ['ok', 'MI 踢 EDL：oem edl 已发送'], toast: '已发送：MI 踢 EDL' },
    'kick-edl-oem': { log: ['ok', '免 BL 进 EDL：oem edl 已发送'], toast: '已发送：免 BL 进 EDL' },
    'install-apk': { log: ['ok', 'adb install → 已安装到当前设备'], toast: '已安装 APK' },
    'scrcpy-start': { log: ['ok', 'scrcpy 已启动，镜像窗口已打开'], toast: '已启动快捷投屏' },
    'gen-ocdt': { log: ['ok', 'OCDT 已生成：ocdt.img'], toast: 'OCDT 已生成' },
    'screenshot': { log: ['ok', '截取屏幕：已保存到 图片\\kun_screenshot.png'], toast: '已截取屏幕' },
    'push-file': { log: ['ok', '发送文件：已推送到 /sdcard/Download'], toast: '文件已发送' },
    'storage-info': { log: ['ok', '读取存储信息：UFS 4.0 · 512 GB（SKhynix）'], toast: '已读取存储信息' },
    'baseband-backup': { log: ['ok', '备份基带分区：modem_a / persist → 资料目录\\backup'], toast: '基带分区已备份' },
    'tools-check': { log: ['ok', '环境体检通过：adb / fastboot / scrcpy 均已就位'], toast: '环境体检通过' },
    'export-diag': { log: ['ok', '诊断包已导出到桌面：kun-diagnostics.json'], toast: '诊断包已导出' },
    'open-logs-dir': { log: ['info', '已打开日志目录：%LOCALAPPDATA%\\KunClientState'], toast: '已打开日志目录' },
    'upload-log': { log: ['ok', '运行日志已上传（需显式同意）'], toast: '日志已上传' },
    'update-check': { log: ['info', '检查更新：当前已是最新版本 1.0.0-beta.11'], toast: '已是最新版本' },
    'factory-reset': { danger: true, log: ['warn', '已确认执行：恢复出厂（原型模拟，未连接真实设备）'], toast: '已执行：恢复出厂（模拟）' },
    'format-disk': { danger: true, log: ['warn', '已确认执行：格式化磁盘（保留分区表）（原型模拟）'], toast: '已执行：格式化磁盘（模拟）' },
    'erase-lun': { danger: true, log: ['warn', '已确认执行：整盘清零（含分区表）（原型模拟）'], toast: '已执行：整盘清零（模拟）' },
    'oem-unlock': { danger: true, log: ['warn', '已确认执行：强开 OEM 解锁（原型模拟）'], toast: '已执行：强开 OEM 解锁（模拟）' },
    'mtk-scan': { log: ['ok', '检测 MTK 端口：MTK USB Port 在线'], toast: 'MTK 端口在线' },
    'mtk-da-info': { log: ['ok', '读取 DA 信息：MT6989 · sv5 · 支持'], toast: '已读取 DA 信息' },
    'mtk-gpt-parse': { log: ['ok', 'MTK GPT 解析：EMMC · 28 个分区'], toast: '已解析分区表' },
    'mtk-bootctrl': { log: ['ok', 'A/B 槽位：活跃 A · A 优先 15（余 7）'], toast: '已读取 A/B 槽位' },
    'mtk-seccfg': { log: ['ok', '安全配置：v3 · HWv3 · 锁 locked'], toast: '已读取安全配置' },
    'mtk-rpmb': { log: ['ok', 'RPMB：正常 · 4 MiB'], toast: '已读取 RPMB' },
    'mtk-flash': { log: ['ok', 'MTK 刷写：已按 scatter 顺序开始（原型模拟）'], toast: '已开始 MTK 刷写' },
    'devmgmt': { log: ['info', '已打开设备管理器'], toast: '已打开设备管理器' },
    'adb-devices': { log: ['ok', '检测 ADB 设备：1 台在线'], toast: 'ADB 设备在线' },
    'fb-devices': { log: ['ok', '检测 Fastboot 设备：1 台在线'], toast: 'Fastboot 设备在线' },
    'direct-console': { log: ['info', 'ADB / Fastboot 直连命令行已打开'], toast: '已打开直连命令行' },
    'kick-edl-lenovo': { log: ['ok', '联想/安卓 踢 EDL：已发送'], toast: '已发送：联想/安卓 踢 EDL' },
    'mi-factory-reset': { danger: true, log: ['warn', '已确认执行：MI 助手恢复出厂（原型模拟）'], toast: '已执行：MI 助手恢复出厂（模拟）' },
    'fb-switch-slot': { log: ['ok', 'Fastboot：已切换 A/B 插槽'], toast: '已切换插槽' },
    'fb-getvar-all': { log: ['ok', '已读取全部 getvar（原型模拟）'], toast: '已读取 getvar' },
    'root-adb-enable': { log: ['ok', 'ROOT 已开启 USB 调试'], toast: '已开启 USB 调试' },
    'root-diag-port': { log: ['ok', 'ROOT 已开启高通基带端口'], toast: '已开启基带端口' },
    'adb-mtp': { log: ['ok', 'ADB 已切换文件传输（MTP）'], toast: '已切换文件传输' },
    'check-bcb': { log: ['ok', 'BCB 检查：未发现异常残留'], toast: 'BCB 正常' },
    'clear-bcb': { danger: true, log: ['warn', '已确认执行：清除 BCB 残留（原型模拟）'], toast: '已清除 BCB（模拟）' },
    'read-gpt-file': { log: ['ok', '已读取 GPT 文件（原型模拟）'], toast: '已读取 GPT 文件' },
    'write-gpt': { danger: true, log: ['warn', '已确认执行：写入 GPT 文件（原型模拟）'], toast: '已写入 GPT 文件（模拟）' },
    'sample-verify': { log: ['ok', '采样校验分区：首块 / 边界 / 32 随机点全部一致'], toast: '采样校验通过' },
    'chip-info': { log: ['ok', '字库牌子：UFS 4.0 · 512 GB（SKhynix）'], toast: '已读取字库信息' },
    'edl-info': { log: ['ok', '读取设备信息：OnePlus 13 · SM8750（原型模拟）'], toast: '已读取设备信息' },
    'edl-reboot': { log: ['ok', 'Firehose 重启：已发送'], toast: '已发送 Firehose 重启' },
    'edl-reboot-system': { log: ['ok', 'Firehose 重启到系统：已发送'], toast: '已发送：重启到系统' },
    'edl-reboot-recovery': { log: ['ok', 'Firehose 重启到 Recovery：已发送'], toast: '已发送：重启到 Recovery' },
    'edl-reboot-fastbootd': { log: ['ok', 'Firehose 重启到 FastbootD：已发送'], toast: '已发送：重启到 FastbootD' },
    'export-gpt-csv': { log: ['ok', '已导出分区表：gpt.csv'], toast: '已导出分区表（CSV）' },
    'export-gpt-txt': { log: ['ok', '已导出分区表：gpt.txt'], toast: '已导出分区表（TXT）' },
    'scan-ports': { log: ['ok', 'EDL 串口枚举：COM3 · Qualcomm HS-USB QDLoader 9008'], toast: '已枚举 1 个 9008 端口' },
    'repair-op': { danger: true, log: ['warn', '已确认执行：修复 OP 底层（原型模拟）'], toast: '已执行：修复 OP 底层（模拟）' },
  };

  /* ── 顶部功能菜单（与旧版一致：快捷操作 / 高通功能 / 辅助功能 / MTK功能）──
     每项都对应真实命令或页面跳转；危险项需在菜单里再点一次确认。 */
  const MENU_BAR = {
    quick: {
      title: '快捷操作',
      items: [
        { g: '重启设备' },
        { label: '重启到系统', cmd: 'reboot-system' },
        { label: '重启到 9008（EDL）', cmd: 'reboot-edl' },
        { label: '重启到 Recovery', cmd: 'reboot-recovery' },
        { label: '重启到 FastbootD', cmd: 'reboot-fastbootd' },
        { label: '重启到 Bootloader（FB）', cmd: 'reboot-fastboot' },
        { g: '一键进 EDL' },
        { label: 'MI 踢 EDL', cmd: 'kick-edl-mi' },
        { label: '联想/安卓 踢 EDL', cmd: 'kick-edl-lenovo' },
        { label: '免 BL 进 EDL（oem edl）', cmd: 'kick-edl-oem' },
        { g: '解锁与清锁' },
        { label: 'MI 助手恢复出厂', cmd: 'mi-factory-reset', danger: true },
        { g: 'Fastboot 工具' },
        { label: 'FB 切换插槽 A/B', cmd: 'fb-switch-slot' },
        { label: 'FB 改机（读取全部 getvar）', cmd: 'fb-getvar-all' },
        { g: 'ROOT / ADB' },
        { label: 'ROOT 开启 USB 调试', cmd: 'root-adb-enable' },
        { label: 'ROOT 开启高通基带端口', cmd: 'root-diag-port' },
        { label: 'ADB 切换文件传输', cmd: 'adb-mtp' },
        { label: '安装 APK 文件', cmd: 'install-apk' },
        { label: '快捷投屏', cmd: 'scrcpy-start' },
        { g: '制作与生成' },
        { label: '生成 OCDT', cmd: 'gen-ocdt' },
      ],
    },
    advanced: {
      title: '高通功能',
      items: [
        { g: '数据维护' },
        { label: '恢复出厂', cmd: 'factory-reset', danger: true },
        { label: '强开 OEM 解锁', cmd: 'oem-unlock', danger: true },
        { label: '备份基带分区', cmd: 'baseband-backup' },
        { label: '检查 BCB 残留', cmd: 'check-bcb' },
        { label: '清除 BCB 残留', cmd: 'clear-bcb', danger: true },
        { g: '存储与分区' },
        { label: '读取存储信息', cmd: 'storage-info' },
        { label: '格式化磁盘（保留分区表）', cmd: 'format-disk', danger: true },
        { label: '整盘清零（含分区表）', cmd: 'erase-lun', danger: true },
        { label: '读取 GPT 文件', cmd: 'read-gpt-file' },
        { label: '写入 GPT 文件', cmd: 'write-gpt', danger: true },
        { label: '采样校验分区', cmd: 'sample-verify' },
        { g: '检测' },
        { label: '字库牌子（UFS / eMMC）', cmd: 'chip-info' },
        { label: '读取设备信息（EDL）', cmd: 'edl-info' },
        { label: 'Firehose 重启', cmd: 'edl-reboot' },
        { label: 'Firehose 重启到系统', cmd: 'edl-reboot-system' },
        { label: 'Firehose 重启到 Recovery', cmd: 'edl-reboot-recovery' },
        { label: 'Firehose 重启到 FastbootD', cmd: 'edl-reboot-fastbootd' },
        { g: '记录与导出' },
        { label: '刷机记录', action: 'goto-log' },
        { label: '快捷指令', action: 'palette' },
        { label: '导出分区表（CSV）', cmd: 'export-gpt-csv' },
        { label: '导出分区表（TXT）', cmd: 'export-gpt-txt' },
      ],
    },
    aux: {
      title: '辅助功能',
      items: [
        { label: '设备管理器', cmd: 'devmgmt' },
        { label: '检测 ADB 设备', cmd: 'adb-devices' },
        { label: '检测 Fastboot 设备', cmd: 'fb-devices' },
        { label: 'ADB / Fastboot 直连', cmd: 'direct-console' },
        { label: 'EDL 串口枚举', cmd: 'scan-ports' },
      ],
    },
    mtk: {
      title: 'MTK功能',
      items: [
        { label: '检测 MTK 端口', cmd: 'mtk-scan' },
        { label: '读取 DA 信息', cmd: 'mtk-da-info' },
        { label: '开始刷写', cmd: 'mtk-flash' },
        { label: '修复 OP 底层', cmd: 'repair-op', danger: true },
        { g: '存储模型（只读）' },
        { label: '解析分区表（GPT）', cmd: 'mtk-gpt-parse' },
        { label: '读取 A/B 槽位', cmd: 'mtk-bootctrl' },
        { label: '读取安全配置', cmd: 'mtk-seccfg' },
        { label: '读取 RPMB', cmd: 'mtk-rpmb' },
      ],
    },
  };

  /* ── 命令面板条目（Ctrl+K）：与顶部四个菜单共用同一份 MENU_BAR 数据 ────── */
  const MENU_TO_PALETTE = { quick: '快捷操作', advanced: '高通功能', aux: '辅助功能', mtk: 'MTK 功能' };
  const COMMANDS = [
    ...MODE_LIST.map((m) => ({
      group: '切换模式',
      label: m.tab,
      sub: m.title,
      keywords: 'mode ' + m.key,
      run: () => setMode(m.key, false, true),
    })),
    { group: '页面', label: '工作台', sub: '刷机与分区', run: () => navigate('workbench') },
    { group: '页面', label: '设备', sub: '设备信息与快捷操作', run: () => navigate('device') },
    { group: '页面', label: '工具箱', sub: '全部工具与快捷指令', run: () => navigate('tools') },
    { group: '页面', label: '刷机记录', sub: '本地 / 云端记录', run: () => navigate('logs', { logTab: 'local' }) },
    { group: '页面', label: '运行日志', sub: '实时日志与筛选', run: () => navigate('logs', { logTab: 'run' }) },
    { group: '页面', label: '设置', sub: '外观 / 刷机 / 维护', run: () => openSettings() },
    ...Object.entries(MENU_BAR).flatMap(([mk, menu]) =>
      menu.items.filter((it) => !it.g).map((it) => ({
        group: MENU_TO_PALETTE[mk],
        label: it.label,
        danger: !!it.danger,
        keywords: mk,
        run: () => {
          if (it.action === 'goto-log') navigate('logs', { logTab: 'run' });
          else if (it.action === 'palette') openPalette();
          else runCmd(it.cmd);
        },
      }))
    ),
  ].map((c) => ({ ...c, key: c.group + '|' + c.label }));

  /* ── 刷机记录演示数据 ─────────────────────────────────────────────────── */
  const RECORDS = {
    local: [
      { time: '2026-12-20 18:22:05', op: '写入分区（3 个）', dev: 'OnePlus 13 · PJZ110', ok: true, dur: '12.4 s' },
      { time: '2026-12-20 18:20:51', op: '读取分区表（GPT）', dev: 'OnePlus 13 · PJZ110', ok: true, dur: '1.2 s' },
      { time: '2026-12-19 21:03:18', op: '小米线刷 · flash_all', dev: 'Xiaomi 14 · houji', ok: true, dur: '46.8 s' },
      { time: '2026-12-19 20:58:02', op: '解析小米线刷包', dev: 'Xiaomi 14 · houji', ok: true, dur: '0.4 s' },
      { time: '2026-12-18 14:11:40', op: '读取 A/B 槽位', dev: 'Redmi K70 · manet', ok: false, dur: '3.0 s' },
      { time: '2026-12-17 09:42:26', op: '环境体检（tools check）', dev: '本机', ok: true, dur: '0.8 s' },
    ],
    cloud: [
      { time: '2026-12-20 18:22:05', op: '写入分区（3 个）', dev: 'OnePlus 13 · PJZ110', ok: true, dur: '12.4 s' },
      { time: '2026-12-19 21:03:18', op: '小米线刷 · flash_all', dev: 'Xiaomi 14 · houji', ok: true, dur: '46.8 s' },
      { time: '2026-12-18 14:11:40', op: '读取 A/B 槽位', dev: 'Redmi K70 · manet', ok: false, dur: '3.0 s' },
      { time: '2026-12-15 10:07:33', op: '写入分区（8 个）', dev: 'OnePlus 13 · PJZ110', ok: true, dur: '31.2 s' },
    ],
  };

  const ACCENTS = [
    { key: 'pine', name: '松墨绿', chip: '#2e6b5e' },
    { key: 'indigo', name: '靛青', chip: '#35598c' },
    { key: 'rust', name: '赭石', chip: '#a2552f' },
    { key: 'ink', name: '石墨', chip: '#3a3f44' },
  ];

  const OPT_DEFS = {
    EDL: [['autoReboot', '自动重启'], ['abFlash', 'A/B通刷'], ['keepData', '保数据'], ['protect', '保护分区'], ['readInfo', '读取信息']],
    FB: [['autoReboot', '自动重启'], ['keepData', '保数据'], ['protect', '保护分区'], ['readInfo', '读取信息']],
    Rec: [['autoReboot', '自动重启'], ['keepData', '保数据'], ['protect', '保护分区'], ['readInfo', '读取信息']],
    FBD: [['autoReboot', '自动重启'], ['clearData', '清除数据'], ['switchSlot', '切换A槽'], ['protect', '保护分区']],
    OS: [['autoReboot', '自动重启'], ['genXml', 'XML/BAT'], ['keepData', '保数据'], ['readInfo', '读取信息']],
    MTK: [['autoReboot', '自动重启'], ['genXml', '生成XML'], ['keepData', '保数据'], ['protect', '保护分区'], ['repairOp', '修复OP底层']],
  };

  /* ── 状态 ─────────────────────────────────────────────────────────────── */
  const seedLogs = () => [
    { time: '12:35:53', kind: 'info', text: '欢迎使用 KunClient beta.11 · 2027 新岁特别版' },
    { time: '12:35:54', kind: 'ok', text: '已连接 OnePlus 13 · EDL 9008 · COM3' },
    { time: '12:35:56', kind: 'info', text: '读取分区表：12 个分区（LUN0-5）' },
    { time: '12:35:58', kind: 'info', text: '已匹配 11 个镜像，已勾选 3 个分区' },
    { time: '12:36:02', kind: 'ok', text: '引导校验通过：firehose' },
    { time: '12:36:05', kind: 'info', text: '等待开始刷写' },
  ];
  const freshFlash = () => ({ running: false, timer: null, index: 0, frac: 0, total: 0, done: 0, stopped: false, resetTimer: null, list: null });

  const state = {
    view: 'workbench',
    mode: 'EDL',
    theme: 'light',
    accent: 'pine',
    festival: 'newyear',
    logTab: 'local',
    logFilter: 'all',
    port: 'COM3',
    baud: '921600',
    storage: 'UFS',
    programmer: 'D:\\ROM\\OnePlus13\\prog_firehose_ddrd.elf',
    cloudLoader: '',
    dir: 'D:\\ROM\\OnePlus13_ColorOS15_A.52',
    paths: {
      fbDir: '',
      recDir: '',
      fbdDir: '',
      osDir: '',
      mtkDa: 'D:\\ROM\\MTK_6989\\da_6989.bin',
      mtkPreloader: 'D:\\ROM\\MTK_6989\\preloader_k6989v1_64.bin',
      mtkAuth: '',
      mtkDir: 'D:\\ROM\\MTK_6989',
    },
    loader: { busy: false, step: 0, total: 0, entry: null, timer: null },
    menu: null,
    mtk: { read: false },
    rowsByMode: Object.fromEntries(Object.keys(PART_DEFS).map((k) => [k, buildRows(k)])),
    opts: { autoReboot: false, abFlash: false, keepData: false, protect: true, readInfo: true, clearData: false, switchSlot: false, genXml: true, repairOp: false },
    flash: freshFlash(),
    pending: '',
    menuConfirm: null,
    logs: seedLogs(),
    settingsOpen: false,
    sheetStatus: '',
    settings: { baud: '921600', compat: false, verify: true, confirmDanger: true, envReport: false, checking: false },
    palette: { open: false, query: '', active: 0, confirmId: null, results: [] },
    device: { lastCheck: '12:36:02' },
  };

  const rowsOf = (mode) => state.rowsByMode[mode] || [];
  const nowTime = () => {
    const d = new Date();
    return [d.getHours(), d.getMinutes(), d.getSeconds()].map((n) => String(n).padStart(2, '0')).join(':');
  };
  const tm = nowTime;

  /* ── Toast ────────────────────────────────────────────────────────────── */
  let toastTimer = null;
  let pendingTimer = null;
  function toast(text) {
    const el = $('#toast');
    el.textContent = text;
    el.classList.add('show');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.remove('show'), 1600);
  }

  /* ── 日志 ─────────────────────────────────────────────────────────────── */
  function logLineHtml(l) {
    const dot = l.kind === 'ok' ? 'ok' : l.kind === 'warn' ? 'warn' : l.kind === 'err' ? 'danger' : 'idle';
    return `<div class="log-line ${l.kind}"><span class="t">${esc(l.time)}</span><i class="dot ${dot}"></i><span class="msg">${esc(l.text)}</span></div>`;
  }
  function pushLog(kind, text) {
    state.logs.push({ time: tm(), kind, text });
    if (state.logs.length > 300) state.logs.shift();
    renderWorkbenchLogs();
    if (state.view === 'logs' && state.logTab === 'run') renderLogsView();
  }

  /* ── 命令执行 ─────────────────────────────────────────────────────────── */
  function runCmd(id) {
    const d = CMD_DEFS[id];
    if (!d) return;
    if (['mtk-gpt-parse', 'mtk-bootctrl', 'mtk-seccfg', 'mtk-rpmb'].includes(id) && !state.mtk.read) {
      state.mtk.read = true;
      if (state.mode === 'MTK') renderWorkbench();
    }
    pushLog(d.log[0], d.log[1]);
    toast(d.toast || d.log[1]);
  }

  /* ── 主题 / 强调色 ────────────────────────────────────────────────────── */
  function applyTheme() {
    document.documentElement.dataset.theme = state.theme;
    const btn = $('#theme-toggle');
    btn.textContent = state.theme === 'light' ? '深色' : '浅色';
    btn.title = state.theme === 'light' ? '切换到深色模式' : '切换到浅色模式';
  }
  function applyAccent() {
    document.documentElement.dataset.accent = state.accent;
  }
  function applyFestival() {
    document.documentElement.dataset.festival = state.festival === 'newyear' ? 'newyear' : 'classic';
  }

  /* ── 新年装饰：少量飘落梅花瓣（固定种子，截图可复现）────────────────── */
  function initPetals() {
    const host = $('#fest-petals');
    if (!host || host.children.length) return;
    const seeds = [
      { left: '6%', w: 5, h: 7, dur: 23, delay: -4, dx: 34, op: 0.32 },
      { left: '19%', w: 7, h: 9, dur: 27, delay: -15, dx: -28, op: 0.28 },
      { left: '34%', w: 4, h: 6, dur: 21, delay: -9, dx: 26, op: 0.34 },
      { left: '51%', w: 6, h: 8, dur: 25, delay: -19, dx: -36, op: 0.26 },
      { left: '67%', w: 5, h: 7, dur: 22, delay: -6, dx: 30, op: 0.32 },
      { left: '81%', w: 7, h: 9, dur: 28, delay: -13, dx: -24, op: 0.28 },
      { left: '93%', w: 4, h: 6, dur: 24, delay: -17, dx: 22, op: 0.3 },
    ];
    host.innerHTML = seeds.map((p) =>
      `<span class="petal" style="left:${p.left};width:${p.w}px;height:${p.h}px;--dur:${p.dur}s;--delay:${p.delay}s;--dx:${p.dx}px;--op:${p.op}"></span>`
    ).join('');
  }

  /* ── 新年问候覆盖层（新岁启封）────────────────────────────────────────── */
  function greetedFlag() {
    try { return sessionStorage.getItem('kw-ny-greeted') === '1'; } catch (_) { return false; }
  }
  function markGreeted() {
    try { sessionStorage.setItem('kw-ny-greeted', '1'); } catch (_) { /* file:// 下忽略 */ }
  }
  function openGreeting() {
    initPetals();
    $('#ny-overlay').hidden = false;
  }
  function closeGreeting(setDismiss) {
    const donBox = $('#ny-dont-box');
    const dontShow = donBox && donBox.classList.contains('on');
    $('#ny-overlay').hidden = true;
    if (setDismiss && dontShow) markGreeted();
  }

  /* ── 刷写完成：纸面上短暂绽放的线描烟花 ───────────────────────────────── */
  let fireworkTimer = null;
  function showFirework() {
    if (state.festival !== 'newyear') return;
    const el = $('#fest-firework');
    if (!el) return;
    el.classList.add('show');
    clearTimeout(fireworkTimer);
    fireworkTimer = setTimeout(() => el.classList.remove('show'), 1500);
  }

  /* ── 字段渲染（工作台左栏参数区）──────────────────────────────────────── */
  const CARET = '<svg width="8" height="8" viewBox="0 0 8 8" aria-hidden="true"><path d="M1.4 2.7L4 5.3L6.6 2.7" fill="none" stroke="currentColor" stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round"/></svg>';

  function menuHtml(key, right, extraClass = '') {
    if (key === 'loader') return loaderMenuHtml();
    const items = MENUS[key] || [];
    return `<div class="menu ${right ? 'right' : ''} ${extraClass}">${items.map((it, i) =>
      `<button class="menu-item" data-act="menu-pick" data-menu="${key}" data-idx="${i}"><span>${esc(it.label)}</span>${it.sub ? `<span class="menu-sub">${esc(it.sub)}</span>` : ''}</button>`
    ).join('')}</div>`;
  }

  function loaderMenuHtml() {
    let html = '<div class="menu right loader-menu" style="width:280px">';
    let last = null;
    LOADER_ITEMS.forEach((it, i) => {
      if (it.group !== last) { html += `<div class="menu-group">${esc(it.group)}</div>`; last = it.group; }
      html += `<button class="menu-item" data-act="menu-pick" data-menu="loader" data-idx="${i}"><span>${esc(it.label)}</span>${it.sub ? `<span class="menu-sub">${esc(it.sub)}</span>` : ''}</button>`;
    });
    return html + '</div>';
  }

  function selectBtn(menuKey, text, width) {
    return `<div class="drop-wrap">` +
      `<button class="ctl select-btn" data-act="menu-toggle" data-menu="${menuKey}" style="width:${width}px"><span>${esc(text)}</span>${CARET}</button>` +
      (state.menu === menuKey ? menuHtml(menuKey, true) : '') +
      '</div>';
  }

  function portLabel() {
    if (state.port === 'COM12') return 'COM12 · MTK 端口';
    if (state.port === 'auto') return '自动识别';
    return '自动识别 · COM3';
  }

  function edlFieldsHtml() {
    const l = state.loader;
    const busy = l.busy && l.entry;
    const pct = busy ? Math.round((l.step / l.total) * 100) : 0;
    const inputVal = busy ? `正在下载：${l.entry.label} · ${l.step}/${l.total} · ${pct}%` : state.programmer;
    const inputPh = busy ? '' : '选择 firehose 引导，或从云端获取…';
    let loaderLabel = '云端引导';
    if (busy) loaderLabel = `下载中 ${pct}%`;
    else if (state.cloudLoader && state.cloudLoader !== 'official') loaderLabel = '云端：' + state.cloudLoader.replace(/ 引导$/, '');
    else if (state.cloudLoader === 'official') loaderLabel = '官方 · 自动识别';

    let html = '';
    html += `<div class="field">` +
      `<span class="field-label">串口</span>` +
      selectBtn('port', portLabel(), 130) +
      `<span class="field-label auto">存储</span>` +
      selectBtn('storage', state.storage, 70) +
      `</div>`;

    html += `<div class="field">` +
      `<span class="field-label">引导文件</span>` +
      `<input class="ctl grow mono" readonly value="${esc(inputVal)}" placeholder="${esc(inputPh)}">` +
      `<div class="drop-wrap"><button class="btn" data-act="menu-toggle" data-menu="programmer">选择…</button>${state.menu === 'programmer' ? menuHtml('programmer', true) : ''}</div>` +
      `<div class="drop-wrap"><button class="btn" data-act="menu-toggle" data-menu="loader" ${busy ? 'disabled' : ''}>${esc(loaderLabel)} ${CARET}</button>${state.menu === 'loader' ? loaderMenuHtml() : ''}</div>` +
      `</div>`;

    if (busy) {
      html += `<div class="field loader-progress"><span class="field-label"></span>` +
        `<span class="lp-text">正在下载：${esc(l.entry.label)}</span>` +
        `<div class="mini-bar"><i style="transform:scaleX(${(l.step / l.total).toFixed(2)})"></i></div>` +
        `<span class="lp-text mono">${l.step}/${l.total} · ${pct}%</span></div>`;
    }

    html += `<div class="field">` +
      `<span class="field-label">资料目录</span>` +
      `<input class="ctl grow mono" readonly value="${esc(state.dir)}" placeholder="选择 rawprogram XML（可多选）或刷机包目录">` +
      `<div class="drop-wrap"><button class="btn" data-act="menu-toggle" data-menu="dir">选择目录</button>${state.menu === 'dir' ? menuHtml('dir', true) : ''}</div>` +
      `<button class="link" data-act="dir-auto">自动识别</button>` +
      `</div>`;

    html += `<div class="field-hint">9008 深刷：需要 Firehose 引导文件；手机进入 9008 后点右上角「检测设备」。</div>`;
    return html;
  }

  function mtkFieldsHtml() {
    const p = state.paths;
    const row = (label, key, placeholder, verb) => `<div class="field">` +
      `<span class="field-label">${label}</span>` +
      `<input class="ctl grow mono" readonly value="${esc(p[key])}" placeholder="${esc(placeholder)}">` +
      `<div class="drop-wrap"><button class="btn" data-act="menu-toggle" data-menu="${key}">${verb}</button>${state.menu === key ? menuHtml(key, true) : ''}</div>` +
      `</div>`;
    return row('引导文件', 'mtkDa', '选择 DA 引导文件（必选）', '选择…') +
      row('预加载器', 'mtkPreloader', '可选', '选择…') +
      row('授权文件', 'mtkAuth', '可选', '选择…') +
      row('刷机包目录', 'mtkDir', '选择含 scatter 分散表的目录', '选刷机包') +
      `<div class="field-hint">MTK 需要 DA / Preloader；BROM 端口多为 MTK USB Port。读取分区表后回填下方只读读数。</div>`;
  }

  function simpleFieldsHtml(mode) {
    const conf = {
      FB: { label: '刷机包目录', key: 'fbDir', ph: '选择小米线刷包目录（含 flash_all.bat / 镜像）', btn: '选刷机包', hint: '小米线刷：选择含 flash_all.bat 与镜像的目录，解析后按脚本顺序刷入（无需设备在线）。' },
      Rec: { label: '镜像目录', key: 'recDir', ph: '选择要刷入的分区镜像目录（可选）', btn: '选镜像', hint: '连接 Recovery 设备后读取分区；擦除需勾选分区后执行。' },
      FBD: { label: '镜像目录', key: 'fbdDir', ph: '选择含 *.img 镜像的目录（OTA 解包后的文件夹）', btn: '选镜像', hint: 'FastbootD：解析目录中的 .img 镜像后按分区刷入。' },
      OS: { label: '资料文件', key: 'osDir', ph: '选择资料文件（可选），连接后自动检测 SU', btn: '选资料', hint: '设备已开机并开启 USB 调试；所有操作走 adb 通道。' },
    }[mode];
    const m = MODE_MAP[mode];
    return `<div class="field"><span class="field-label">设备</span><span class="conn-inline"><i class="dot ok"></i>${esc(m.headConn)}</span></div>` +
      `<div class="field"><span class="field-label">${esc(conf.label)}</span>` +
      `<input class="ctl grow mono" readonly value="${esc(state.paths[conf.key])}" placeholder="${esc(conf.ph)}">` +
      `<div class="drop-wrap"><button class="btn" data-act="menu-toggle" data-menu="${conf.key}">${esc(conf.btn)}</button>${state.menu === conf.key ? menuHtml(conf.key, true) : ''}</div>` +
      `</div>` +
      `<div class="field-hint">${esc(conf.hint)}</div>`;
  }

  function renderFields() {
    const box = $('#mode-fields');
    if (state.mode === 'EDL') box.innerHTML = edlFieldsHtml();
    else if (state.mode === 'MTK') box.innerHTML = mtkFieldsHtml();
    else box.innerHTML = simpleFieldsHtml(state.mode);
  }

  /* ── 顶部功能菜单条（快捷操作 / 高通功能 / 辅助功能 / MTK功能）────────── */
  function menuBarMenuHtml(key) {
    const menu = MENU_BAR[key];
    const html = menu.items.map((it, i) => {
      if (it.g) return `<div class="menu-group">── ${esc(it.g)} ──</div>`;
      const ck = key + '|' + i;
      const confirming = state.menuConfirm === ck;
      return `<button class="menu-item ${confirming ? 'confirm' : ''}" data-act="menupick" data-menu="${key}" data-idx="${i}">` +
        `<span>${confirming ? '确认执行：' + esc(it.label) + '？' : esc(it.label)}</span>` +
        (it.danger && !confirming ? '<span class="menu-tag">危险</span>' : '') +
        `</button>`;
    }).join('');
    return `<div class="menu scroll">${html}</div>`;
  }

  function renderMenuBar() {
    const bar = $('#menu-bar');
    if (!bar) return;
    bar.innerHTML = Object.keys(MENU_BAR).map((key) => {
      const menu = MENU_BAR[key];
      const open = state.menu === key;
      return `<div class="drop-wrap"><button class="menu-trigger ${open ? 'active' : ''}" data-act="menu-toggle" data-menu="${key}">${esc(menu.title)} ${CARET}</button>${open ? menuBarMenuHtml(key) : ''}</div>`;
    }).join('');
  }

  function refreshMenus() {
    if (state.view !== 'workbench') return;
    renderMenuBar();
    renderFields();
  }

  /* ── 操作按钮行：读分区表 / 读分区 / 擦分区 / 写分区（FBD 为专属文案）──── */
  function opLabels() {
    return state.mode === 'FBD'
      ? ['分析分区表', '提取分区', '修复FBD', '刷入分区']
      : ['读分区表', '读分区', '擦分区', '写分区'];
  }

  function renderOps() {
    const row = $('#op-row');
    if (!row) return;
    const busy = state.flash.running;
    row.innerHTML = opLabels().map((label) => {
      const primary = label === '写分区' || label === '刷入分区';
      const pending = state.pending === label;
      return `<button class="btn op-btn ${primary ? 'primary' : ''} ${pending ? 'pending' : ''}" data-act="op" data-label="${esc(label)}" ${busy ? 'disabled' : ''}>${pending ? '确认?' : esc(label)}</button>`;
    }).join('');
  }

  function runOp(label) {
    if (state.flash.running) return;
    const dangerous = label === '擦分区' || label === '写分区' || label === '刷入分区';
    if (dangerous && state.pending !== label) {
      state.pending = label;
      if (pendingTimer) clearTimeout(pendingTimer);
      pendingTimer = setTimeout(() => { state.pending = ''; renderOps(); }, 5000);
      renderOps();
      return;
    }
    state.pending = '';
    if (pendingTimer) { clearTimeout(pendingTimer); pendingTimer = null; }
    doOp(label);
  }

  function doOp(label) {
    const isMtk = state.mode === 'MTK';
    if (label === '读分区表' || label === '分析分区表') {
      state.pending = '';
      renderOps();
      readTable();
      return;
    }
    if (label === '读分区' || label === '提取分区') {
      const n = isMtk ? 28 : rowsOf(state.mode).length;
      pushLog('ok', `${isMtk ? 'MTK ' : ''}读分区：已读取 ${n} 个分区（原型模拟）`);
      toast('已读取分区');
      renderOps();
      return;
    }
    if (label === '修复FBD') {
      pushLog('ok', '修复 FastbootD 分区表：已重建 super 元数据（原型模拟）');
      toast('已修复 FastbootD 分区表');
      renderOps();
      return;
    }
    if (label === '写分区' || label === '刷入分区') {
      renderOps();
      if (isMtk) runCmd('mtk-flash');
      else startFlash();
      return;
    }
    if (label === '擦分区') {
      if (isMtk) {
        pushLog('warn', 'MTK 擦分区：需先在 scatter 表勾选分区（原型模拟）');
        toast('MTK 擦分区（原型模拟）');
        renderOps();
        return;
      }
      const sel = rowsOf(state.mode).filter((r) => r.checked);
      if (!sel.length) {
        toast('先勾选要擦除的分区');
        pushLog('warn', '未选择任何分区，已取消擦除');
        renderOps();
        return;
      }
      sel.forEach((r) => { r.flashed = false; r.status = '已擦除'; r.tone = 'warn'; });
      pushLog('ok', `擦除已选 ${sel.length} 个分区（原型模拟）`);
      toast(`已擦除 ${sel.length} 个分区（模拟）`);
      renderRows();
      renderTask();
    }
  }

  function renderOptions() {
    $('#mode-options').innerHTML = (OPT_DEFS[state.mode] || []).map(([key, label]) =>
      `<button class="check ${state.opts[key] ? 'on' : ''}" data-act="opt" data-key="${key}"><span class="box"></span>${esc(label)}</button>`
    ).join('');
  }

  /* ── 分区表 ───────────────────────────────────────────────────────────── */
  function mtkPanelHtml() {
    const m = state.mtk;
    const v = (on, text) => on ? text : '— 尚未读取';
    return `<div class="step-title">MTK 刷写步骤</div>` +
      `<ol class="steps">` +
      `<li>选择引导文件（DA，必选），预加载器与授权文件可选</li>` +
      `<li>选择 MTK 刷机包目录（包含 scatter 分散表与镜像）</li>` +
      `<li>点「读取分区表」，或在命令面板（Ctrl+K）中解析分区、槽位与安全配置</li>` +
      `</ol>` +
      `<div class="readings"><div class="readings-title">只读读数 <span class="muted">（由 MTK 存储层解析回填）</span></div>` +
      `<div class="read-row"><span class="rk">存储</span><span class="rv mono ${m.read ? 'ok' : ''}">${esc(v(m.read, 'EMMC · 已解析 28 个分区'))}</span></div>` +
      `<div class="read-row"><span class="rk">A/B 槽</span><span class="rv mono ${m.read ? 'ok' : ''}">${esc(v(m.read, '活跃 A 槽 · A 优先 15（余 7）· B 优先 14（余 7）'))}</span></div>` +
      `<div class="read-row"><span class="rk">安全配置</span><span class="rv mono ${m.read ? 'ok' : ''}">${esc(v(m.read, 'v3 · HWv3 · 锁 locked / 关键锁 locked'))}</span></div>` +
      `<div class="read-row"><span class="rk">RPMB</span><span class="rv mono ${m.read ? 'ok' : ''}">${esc(v(m.read, '正常 · 4 MiB'))}</span></div>` +
      `</div>`;
  }

  function renderTableHead() {
    const m = MODE_MAP[state.mode];
    $('#table-label').textContent = m.hasTable ? '分区' : 'MTK 存储';
    const actions = $('#table-actions');
    if (m.hasTable) {
      actions.innerHTML = `<button class="link" data-act="read-table">${esc(m.readLabel)}</button>` +
        `<button class="link" data-act="select-all">全选</button>` +
        `<button class="link" data-act="clear-all">清空</button>`;
    } else {
      actions.innerHTML = `<button class="link" data-act="read-table">读取分区表</button>`;
    }
  }

  function renderRows() {
    const m = MODE_MAP[state.mode];
    const rows = rowsOf(state.mode);
    const table = $('#ptable');
    const panel = $('#mtk-panel');
    table.hidden = !m.hasTable;
    panel.hidden = m.hasTable;

    if (!m.hasTable) {
      $('#partition-count').textContent = '';
      $('#check-all').classList.remove('on', 'partial');
      panel.innerHTML = mtkPanelHtml();
      $('#table-summary').textContent = state.mtk.read
        ? '已回填 MTK 只读读数 · 与分区表一同保存在任务上下文'
        : 'MTK 模式不显示分区表：点「读取分区表」回填只读读数';
      return;
    }

    const checkable = rows.filter((r) => !r.disabled);
    const sel = checkable.filter((r) => r.checked);
    const chk = $('#check-all');
    chk.classList.toggle('on', checkable.length > 0 && sel.length === checkable.length);
    chk.classList.toggle('partial', sel.length > 0 && sel.length < checkable.length);

    $('#partition-count').textContent = `共 ${rows.length} 个分区`;
    $('#ptable-body').innerHTML = rows.map((r, i) => {
      const tone = r.tone === 'muted' ? 't-muted' : r.tone === 'wait' ? 't-wait' : r.tone === 'warn' ? 't-warn' : r.tone === 'err' ? 't-err' : 't-ok';
      return `<div class="prow ${r.checked ? 'sel' : ''} ${r.disabled ? 'disabled' : ''}" data-act="row" data-i="${i}">` +
        `<span class="cell-check"><span class="box ${r.checked ? 'on' : ''}"></span></span>` +
        `<span class="pname">${esc(r.name)}</span>` +
        `<span class="pfile">${esc(r.file || '—')}</span>` +
        `<span class="psize">${esc(r.size || '—')}</span>` +
        `<span class="pstatus ${tone}">${esc(r.status)}</span>` +
        `</div>`;
    }).join('');

    const total = sel.reduce((a, r) => a + toMB(r.size), 0);
    $('#table-summary').textContent = sel.length
      ? `已选 ${sel.length} 个分区 · ${sel.map((r) => r.name).join('、')} · 共 ${fmtMB(total)}`
      : '勾选分区表中的分区后开始刷写';
  }

  function renderModeTabs() {
    $('#mode-tabs').innerHTML = MODE_LIST.map((m) =>
      `<button class="tab ${state.mode === m.key ? 'active' : ''}" role="tab" aria-selected="${state.mode === m.key}" data-act="mode" data-mode="${m.key}">${esc(m.tab)}</button>`
    ).join('');
  }

  /* ── 右栏：任务 / 设备信息 / 日志 ─────────────────────────────────────── */
  function renderTask() {
    const f = state.flash;
    const isMtk = state.mode === 'MTK';
    let title;
    let sub;
    if (isMtk) {
      title = 'MTK 刷写';
      sub = (state.paths.mtkDa && state.paths.mtkDir)
        ? 'DA 与刷机包已就绪<br>按 scatter 顺序写入'
        : '先选择 DA 引导与刷机包目录';
    } else {
      const sel = rowsOf(state.mode).filter((r) => r.checked);
      const total = sel.reduce((a, r) => a + toMB(r.size), 0);
      if (f.stopped && f.list) {
        title = `已停止 · 完成 ${f.done}/${f.total}`;
      } else if (sel.length) {
        title = `已选择 ${sel.length} 个分区`;
      } else {
        title = '尚未选择分区';
      }
      sub = sel.length
        ? `${sel.slice(0, 4).map((r) => esc(r.name)).join('、')}${sel.length > 4 ? ' 等' : ''}<br>共 ${fmtMB(total)}`
        : '勾选左侧分区表中的分区后开始刷写';
    }
    $('#task-title').textContent = title;
    $('#task-sub').innerHTML = sub;

    $('#btn-stop').disabled = !f.running;
    $('#btn-backup').disabled = f.running;

    syncProgress();
    renderOps();
    renderStatusbar();
  }

  function syncProgress() {
    const f = state.flash;
    const cur = f.list && f.list[f.index] ? f.list[f.index] : null;
    const frac = Math.min(1, Math.max(0, f.frac));
    const pct = Math.round(frac * 100);
    let label = '当前分区';
    if (f.running && cur) label = `${cur.name} · ${pct}%`;
    else if (f.stopped && cur) label = `已停止 · ${cur.name} · ${pct}%`;
    else if (!f.running && f.total > 0 && f.done >= f.total && f.frac >= 1) label = '刷写完成';
    $('#progress-label').textContent = label;
    $('#progress-pct').textContent = (f.total > 0 || f.frac > 0) ? pct + '%' : '0%';

    const overall = f.total > 0 ? Math.min(1, (f.done + (f.running || f.stopped ? frac : 0)) / f.total) : 0;
    const showMini = f.running || f.frac > 0;
    const statusFlash = $('#status-flash');
    statusFlash.hidden = !showMini;
    $('#status-mini-fill').style.transform = `scaleX(${(f.stopped || f.running ? overall : frac).toFixed(3)})`;
    $('#status-flash-pct').textContent = Math.round((f.stopped || f.running ? overall : frac) * 100) + '%';
    $('#progress-fill').style.transform = `scaleX(${frac.toFixed(3)})`;
  }

  function renderKv() {
    const m = state.mode;
    let pairs;
    if (m === 'EDL') {
      pairs = [['型号', 'OnePlus 13'], ['芯片', 'SM8750'], ['存储', 'UFS 4.0 · 512 GB'], ['系统', 'Android 15 · ColorOS 15'], ['解锁', '已解锁 · 槽位 A']];
    } else if (m === 'MTK') {
      pairs = [['存储', state.mtk.read ? 'EMMC' : '—'], ['分区表', state.mtk.read ? '已解析 28 个分区' : '尚未读取'], ['当前槽位', state.mtk.read ? 'A' : '—'], ['安全锁', state.mtk.read ? 'locked' : '—']];
    } else if (m === 'FB') {
      pairs = [['模式', '小米线刷'], ['连接', 'USB · Fastboot'], ['脚本', state.paths.fbDir ? 'flash_all.bat' : '尚未选择'], ['芯片', 'SM8750'], ['存储', 'UFS 4.0 · 512 GB']];
    } else if (m === 'FBD') {
      pairs = [['模式', 'FastbootD'], ['连接', 'USB · FastbootD'], ['镜像', state.paths.fbdDir ? '已解析 6 个 .img' : '尚未选择'], ['芯片', 'SM8750'], ['存储', 'UFS 4.0 · 512 GB']];
    } else if (m === 'Rec') {
      pairs = [['模式', 'Recovery'], ['连接', 'USB · Recovery'], ['芯片', 'SM8750'], ['存储', 'UFS 4.0 · 512 GB'], ['分区', '已查找 5 个']];
    } else {
      pairs = [['模式', '系统内 · ADB'], ['连接', 'USB · ADB 调试'], ['芯片', 'SM8750'], ['存储', 'UFS 4.0 · 512 GB'], ['Root', '未安装']];
    }
    $('#device-kv').innerHTML = pairs.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v)}</dd>`).join('');
  }

  function renderWorkbenchLogs() {
    const list = $('#log-list');
    if (!list) return;
    list.innerHTML = state.logs.slice(-6).map(logLineHtml).join('');
    list.scrollTop = list.scrollHeight;
  }

  function renderTitleStatus() {
    $('#title-status-text').textContent = 'OnePlus 13 · ' + MODE_MAP[state.mode].conn;
  }

  function renderWorkbench() {
    renderModeTabs();
    renderMenuBar();
    renderFields();
    renderOptions();
    renderTableHead();
    renderRows();
    renderTask();
    renderKv();
    renderWorkbenchLogs();
    renderTitleStatus();
  }

  /* ── 状态栏 ───────────────────────────────────────────────────────────── */
  function renderStatusbar() {
    const m = MODE_MAP[state.mode];
    const portText = state.port === 'COM12' ? 'COM12' : 'COM3';
    $('#status-conn').textContent = state.mode === 'EDL'
      ? `${portText} · ${state.baud} · ${state.storage}`
      : m.headConn;
    $('#head-conn').textContent = m.headConn;

    let summary;
    if (state.mode === 'MTK') {
      summary = state.mtk.read ? 'MTK 只读读数已回填' : 'MTK 模式';
    } else {
      const sel = rowsOf(state.mode).filter((r) => r.checked);
      const total = sel.reduce((a, r) => a + toMB(r.size), 0);
      summary = sel.length ? `已选 ${sel.length} 个分区 · ${fmtMB(total)}` : '未选择分区';
    }
    $('#status-summary').textContent = summary;

    const f = state.flash;
    const statusText = $('#status-text');
    const dot = $('#status-dot');
    if (f.running) { statusText.textContent = '正在刷写…'; dot.className = 'dot warn'; }
    else if (f.stopped) { statusText.textContent = '已停止'; dot.className = 'dot warn'; }
    else { statusText.textContent = '就绪'; dot.className = 'dot ok'; }
  }

  /* ── 刷写进度 ─────────────────────────────────────────────────────────── */
  function hardResetProgress() {
    const f = state.flash;
    if (f.timer) clearInterval(f.timer);
    if (f.resetTimer) clearTimeout(f.resetTimer);
    state.flash = freshFlash();
    const fill = $('#progress-fill');
    const mini = $('#status-mini-fill');
    if (fill) { fill.style.transition = 'none'; fill.style.transform = 'scaleX(0)'; requestAnimationFrame(() => { fill.style.transition = ''; }); }
    if (mini) { mini.style.transition = 'none'; mini.style.transform = 'scaleX(0)'; requestAnimationFrame(() => { mini.style.transition = ''; }); }
  }

  function startFlash() {
    if (state.flash.running) return;
    if (state.mode === 'MTK') {
      runCmd('mtk-flash');
      return;
    }
    const sel = rowsOf(state.mode).filter((r) => r.checked && !r.disabled);
    if (!sel.length) {
      toast('先勾选要刷入的分区');
      pushLog('warn', '未选择任何分区，已取消刷写');
      return;
    }
    if (state.flash.resetTimer) clearTimeout(state.flash.resetTimer);
    const f = freshFlash();
    f.running = true;
    f.total = sel.length;
    f.list = sel;
    state.flash = f;
    pushLog('info', `开始刷写 ${sel.length} 个分区（${MODE_MAP[state.mode].title}）`);
    renderTask();

    f.timer = setInterval(() => {
      const cur = state.flash;
      if (!cur.running) return;
      cur.frac += 0.055;
      if (cur.frac >= 1) {
        const row = cur.list[cur.index];
        row.flashed = true;
        row.status = '已写入';
        row.tone = 'ok';
        pushLog('ok', `${row.name} 写入完成`);
        cur.done += 1;
        cur.index += 1;
        cur.frac = 0;
        if (cur.index >= cur.total) { finishFlash(); return; }
        renderRows();
        renderTask();
        return;
      }
      syncProgress();
    }, 70);
  }

  function finishFlash() {
    const f = state.flash;
    if (f.timer) { clearInterval(f.timer); f.timer = null; }
    f.running = false;
    f.frac = 1;
    pushLog('ok', `刷写完成 · ${f.total} 个分区全部通过校验`);
    toast(state.festival === 'newyear' ? '刷写完成 · 新岁顺遂' : '刷写完成');
    showFirework();
    renderRows();
    renderTask();
    f.resetTimer = setTimeout(() => {
      if (state.flash.running) return;
      hardResetProgress();
      renderRows();
      renderTask();
    }, 1800);
  }

  function stopFlash() {
    const f = state.flash;
    if (!f.running) return;
    if (f.timer) { clearInterval(f.timer); f.timer = null; }
    f.running = false;
    f.stopped = true;
    const cur = f.list && f.list[f.index] ? f.list[f.index] : null;
    pushLog('warn', `已请求停止：进度冻结在 ${f.done}/${f.total}${cur ? '（' + cur.name + '）' : ''}`);
    toast('已停止 · 进度已冻结');
    renderTask();
  }

  function backupSelected() {
    if (state.mode === 'MTK') { toast('MTK 模式按 scatter 勾选备份（原型示意）'); pushLog('info', 'MTK 备份：请在命令面板使用「备份基带分区」'); return; }
    const sel = rowsOf(state.mode).filter((r) => r.checked);
    if (!sel.length) { toast('先勾选要备份的分区'); pushLog('warn', '未选择任何分区，已取消备份'); return; }
    pushLog('ok', `已备份所选 ${sel.length} 个分区 → 资料目录\\backup`);
    toast(`已备份 ${sel.length} 个分区`);
  }

  function setRowChecked(r, on) {
    if (r.disabled) return;
    r.checked = on;
    r.flashed = false;
    r.status = on ? '待写入' : '已匹配';
    r.tone = on ? 'wait' : 'ok';
  }

  function resetIfIdle() {
    if (!state.flash.running && (state.flash.total > 0 || state.flash.stopped)) hardResetProgress();
  }

  /* ── 右侧视图：设备 / 工具箱 / 刷机记录 ───────────────────────────────── */
  function renderDevice() {
    $('#device-pad').innerHTML =
      `<div class="device-head">` +
        `<div>` +
          `<h2 class="device-name">OnePlus 13 <span class="device-model">PJZ110</span></h2>` +
          `<div class="device-sub">骁龙 8 至尊版（SM8750）· Android 15 · ColorOS 15 · 已解锁</div>` +
        `</div>` +
        `<div class="device-head-right">最近检测 ${esc(state.device.lastCheck)}</div>` +
      `</div>` +
      `<div class="device-grid">` +
        `<div><div class="pane-title">设备信息</div><div class="info-list">` +
          INFO_ROWS.map(([k, v, mono]) => `<div class="info-row"><span class="k">${esc(k)}</span><span class="v ${mono ? 'mono' : ''}">${esc(v)}</span></div>`).join('') +
        `</div></div>` +
        `<div><div class="pane-title">快捷操作</div><div class="action-list">` +
          DEVICE_ACTIONS.map((a) => `<div class="action-row"><div><div class="a-title">${esc(a.title)}</div><div class="a-desc">${esc(a.desc)}</div></div><button class="link accent" data-act="cmd" data-cmd="${a.cmd}">执行</button></div>`).join('') +
        `</div></div>` +
      `</div>`;
  }

  function toolAttrs(t) {
    if (t.kind === 'mode') return `data-act="goto-mode" data-mode="${t.mode}"`;
    if (t.kind === 'view') return `data-act="nav" data-view="${t.view}"`;
    if (t.kind === 'log') return `data-act="goto-log" data-logtab="${t.tab}"`;
    return `data-act="cmd" data-cmd="${t.cmd}"`;
  }
  function toolGroupHtml(g) {
    return `<div class="tool-group-title">${esc(g.group)}</div>` + g.items.map((t) =>
      `<div class="tool-row"><div><div class="tool-title">${esc(t.title)}</div><div class="tool-desc">${esc(t.desc)}</div></div>` +
      `<button class="link accent" ${toolAttrs(t)}>${t.kind === 'cmd' ? '执行' : '打开'}</button></div>`
    ).join('');
  }
  function renderTools() {
    $('#tools-wrap').innerHTML =
      `<div class="tool-col">${toolGroupHtml(TOOLS[0])}${toolGroupHtml(TOOLS[1])}</div>` +
      `<div class="tool-col">${toolGroupHtml(TOOLS[2])}${toolGroupHtml(TOOLS[3])}</div>`;
  }

  function renderLogsTabs() {
    const tabs = [['local', '本地记录'], ['cloud', '云端记录'], ['run', '运行日志']];
    $('#logs-tabs').innerHTML = tabs.map(([k, l]) =>
      `<button class="tab ${state.logTab === k ? 'active' : ''}" role="tab" aria-selected="${state.logTab === k}" data-act="log-tab" data-tab="${k}">${l}</button>`
    ).join('');
    const actions = $('#logs-actions');
    if (state.logTab === 'local') {
      actions.innerHTML = `<button class="link" data-act="logs-refresh">刷新</button><button class="btn" data-act="logs-export">导出 CSV</button>`;
    } else if (state.logTab === 'cloud') {
      actions.innerHTML = `<button class="link" data-act="logs-refresh">刷新</button>`;
    } else {
      actions.innerHTML = `<button class="link" data-act="log-copy">复制</button><button class="link" data-act="log-clear">清空</button><button class="btn" data-act="log-export">导出日志</button>`;
    }
  }

  function renderLogsView() {
    renderLogsTabs();
    const wrap = $('#logs-wrap');
    if (state.logTab === 'run') {
      const filters = [['all', '全部'], ['info', '信息'], ['ok', '成功'], ['warn', '提示'], ['err', '错误']];
      const list = state.logs.filter((l) => state.logFilter === 'all' || l.kind === state.logFilter);
      wrap.innerHTML =
        `<div class="log-toolbar">${filters.map(([k, l]) => `<button class="filter-chip ${state.logFilter === k ? 'active' : ''}" data-act="log-filter" data-filter="${k}">${l}</button>`).join('')}` +
        `<span class="muted-note" style="margin-left:auto">共 ${state.logs.length} 条</span></div>` +
        `<div class="log-full">${list.map(logLineHtml).join('') || '<div class="p-empty">当前筛选下暂无日志</div>'}</div>` +
        `<div class="logs-foot">运行日志来自真实事件（由 Rust 写入 LogBus）；本页为原型演示数据。</div>`;
      wrap.scrollTop = wrap.scrollHeight;
      return;
    }
    const recs = RECORDS[state.logTab];
    wrap.innerHTML =
      `<table class="record-table"><thead><tr><th style="width:146px">时间</th><th>操作</th><th style="width:170px">设备</th><th style="width:74px">结果</th><th class="num" style="width:72px">耗时</th></tr></thead><tbody>` +
      recs.map((r) =>
        `<tr><td class="tm">${esc(r.time)}</td><td>${esc(r.op)}</td><td class="dev">${esc(r.dev)}</td>` +
        `<td><span class="result ${r.ok ? 'ok' : 'fail'}"><i class="dot ${r.ok ? 'ok' : 'danger'}"></i>${r.ok ? '成功' : '失败'}</span></td>` +
        `<td class="num mono">${esc(r.dur)}</td></tr>`
      ).join('') +
      `</tbody></table>` +
      `<div class="logs-foot">${state.logTab === 'local'
        ? `本地记录保存在 flash-history.jsonl，只记录动设备的动作，共 ${recs.length} 条。`
        : '云端记录跟随账号同步，换电脑登录同一账号也能查到完整历史。'}</div>`;
  }

  /* ── 设置覆盖层 ───────────────────────────────────────────────────────── */
  function renderSettings() {
    const body = $('#sheet-body');
    const top = body.scrollTop;
    const s = state.settings;
    const sw = (on) => `aria-checked="${on}"`;
    body.innerHTML =
      `<h3 class="set-h">外观</h3>` +
      `<div class="set-row"><div><div class="set-label">深浅色</div><div class="set-desc">纸白底色 / 深色降低夜间亮度，只改颜色不改布局</div></div>` +
        `<div class="set-control"><div class="segmented">` +
          `<button class="${state.theme === 'light' ? 'active' : ''}" data-act="set-theme" data-value="light">浅色</button>` +
          `<button class="${state.theme === 'dark' ? 'active' : ''}" data-act="set-theme" data-value="dark">深色</button>` +
        `</div></div></div>` +
      `<div class="set-row"><div><div class="set-label">强调色</div><div class="set-desc">只用于主按钮、选中标记与进度，不改变底色</div></div>` +
        `<div class="set-control"><div class="swatches">` +
          ACCENTS.map((a) => `<button class="swatch ${state.accent === a.key ? 'active' : ''}" data-act="set-accent" data-value="${a.key}"><span class="chip" style="background:${a.chip}"></span>${a.name}</button>`).join('') +
          `<button class="swatch" data-act="custom-accent">自定义…</button>` +
        `</div></div></div>` +
      `<div class="set-row"><div><div class="set-label">界面字体</div><div class="set-desc">中文使用系统自带的雅黑 UI，避免多字体混排</div></div>` +
        `<div class="set-control"><select class="ctl" id="font-select" style="width:158px"><option>Microsoft YaHei UI</option><option>微软雅黑</option><option>等线</option></select></div></div>` +
      `<div class="set-row"><div><div class="set-label">标题栏</div><div class="set-desc">固定使用浅灰 / 深灰 chrome 色，不随强调色变化</div></div><span class="set-value">简洁灰色</span></div>` +
      `<div class="set-row"><div><div class="set-label">新年外观</div><div class="set-desc">保留纸墨与松墨绿主题，仅叠加灯笼、回纹、窗花、梅花与朱砂印章</div></div>` +
        `<div class="set-control"><div class="segmented">` +
          `<button class="${state.festival === 'newyear' ? 'active' : ''}" data-act="set-festival" data-value="newyear">新年</button>` +
          `<button class="${state.festival === 'classic' ? 'active' : ''}" data-act="set-festival" data-value="classic">标准</button>` +
        `</div></div></div>` +

      `<h3 class="set-h">刷机</h3>` +
      `<div class="set-row"><div><div class="set-label">MTK 串口波特率</div><div class="set-desc">MTK BROM / DA 串口通信速率</div></div>` +
        `<div class="set-control"><div class="segmented">` +
          ['115200', '460800', '921600'].map((b) => `<button class="${s.baud === b ? 'active' : ''}" data-act="set-baud" data-value="${b}">${b}</button>`).join('') +
        `</div></div></div>` +
      `<div class="set-row"><div><div class="set-label">兼容模式</div><div class="set-desc">每次写入后增加短暂间隔，老设备或劣质线材更稳定</div></div>` +
        `<button class="switch" role="switch" ${sw(s.compat)} data-act="toggle-setting" data-key="compat"></button></div>` +
      `<div class="set-row"><div><div class="set-label">写后回读校验</div><div class="set-desc">写入完成后回读前 4 KiB 核对，失败时明确提示</div></div>` +
        `<button class="switch" role="switch" ${sw(s.verify)} data-act="toggle-setting" data-key="verify"></button></div>` +
      `<div class="set-row"><div><div class="set-label">危险操作二次确认</div><div class="set-desc">擦除分区、恢复出厂、写引导前需要再次确认</div></div>` +
        `<button class="switch" role="switch" ${sw(s.confirmDanger)} data-act="toggle-setting" data-key="confirmDanger"></button></div>` +
      `<div class="set-row"><div><div class="set-label">设备授权（VIP 签名）</div><div class="set-desc">小米 888 及更早可选内置签名；OPPO 需 digest + sign</div></div>` +
        `<div class="set-control"><button class="btn" data-act="open-auth">打开授权…</button></div></div>` +

      `<h3 class="set-h">维护</h3>` +
      `<div class="set-row"><div><div class="set-label">当前版本</div><div class="set-desc">2026-12-20 发布 · Beta 通道 · 更新包校验 SHA-256 + ECDSA P-256</div></div><span class="set-value mono">1.0.0-beta-20261220.11</span></div>` +
      `<div class="set-row"><div><div class="set-label">新年问候</div><div class="set-desc">重新打开「新岁启封」问候页，查看窗花团花与新年祝语</div></div>` +
        `<div class="set-control"><button class="btn" data-act="open-greeting">再看一次</button></div></div>` +
      `<div class="set-row"><div><div class="set-label">更新</div><div class="set-desc">正式版也会收到 Beta 更新；未配置验签公钥时一律拒绝安装</div></div>` +
        `<div class="set-control"><button class="btn primary" id="btn-check-update" data-act="check-update" ${s.checking ? 'disabled' : ''}>${s.checking ? '检查中…' : '检查更新'}</button><button class="btn" data-act="apply-update" ${s.checking ? 'disabled' : ''}>一键更新并安装</button></div></div>` +
      `<div class="set-row"><div><div class="set-label">日志与诊断</div><div class="set-desc">日志与设置保存在本地 %LOCALAPPDATA%\\KunClientState</div></div>` +
        `<div class="set-control set-actions">` +
          `<button class="btn" data-act="open-logs-dir">打开日志目录</button>` +
          `<button class="btn" data-act="export-diag">导出诊断</button>` +
          `<button class="btn" data-act="upload-log">上传日志</button>` +
        `</div></div>` +
      `<div class="set-row"><div><div class="set-label">环境检测上报</div><div class="set-desc">默认关闭。开启后仅上报系统版本与依赖状态，便于定位刷机环境问题</div></div>` +
        `<button class="switch" role="switch" ${sw(s.envReport)} data-act="toggle-setting" data-key="envReport"></button></div>`;
    body.scrollTop = top;
    $('#sheet-status').textContent = state.sheetStatus;
  }
  function setSheetStatus(text) {
    state.sheetStatus = text;
    const el = $('#sheet-status');
    if (el) el.textContent = text;
  }
  function openSettings() {
    state.settingsOpen = true;
    state.sheetStatus = '';
    $('#overlay').hidden = false;
    renderSettings();
  }
  function closeSettings() {
    state.settingsOpen = false;
    $('#overlay').hidden = true;
  }

  /* ── 命令面板 ─────────────────────────────────────────────────────────── */
  function renderPalette() {
    const q = state.palette.query.trim().toLowerCase();
    const res = COMMANDS.filter((c) => !q || (c.label + ' ' + c.group + ' ' + (c.keywords || '')).toLowerCase().includes(q));
    state.palette.results = res;
    if (state.palette.active >= res.length) state.palette.active = Math.max(0, res.length - 1);
    let html = '';
    let lastGroup = null;
    res.forEach((c, i) => {
      if (c.group !== lastGroup) { html += `<div class="p-group">${esc(c.group)}</div>`; lastGroup = c.group; }
      const active = i === state.palette.active;
      const confirming = state.palette.confirmId === c.key;
      html += `<button class="p-item ${active ? 'active' : ''} ${confirming ? 'confirm' : ''}" data-act="palette-run" data-idx="${i}">` +
        `<span class="p-label">${confirming ? '确认执行：' + esc(c.label) + '？' : esc(c.label)}</span>` +
        (c.danger ? '<span class="p-tag">危险</span>' : '') +
        (c.sub ? `<span class="p-sub">${esc(c.sub)}</span>` : '') +
        `</button>`;
    });
    $('#palette-list').innerHTML = res.length ? html : '<div class="p-empty">没有匹配的命令</div>';
    const confirmCmd = res.find((c) => c.key === state.palette.confirmId);
    $('#palette-hint').textContent = confirmCmd ? `再按 Enter 确认执行「${confirmCmd.label}」` : '↑↓ 选择 · Enter 执行';
    $('#palette-hint').parentElement.classList.toggle('danger', !!confirmCmd);
    $('#palette-count').textContent = `${res.length} 项`;
    const activeEl = $('#palette-list .p-item.active');
    if (activeEl && activeEl.scrollIntoView) activeEl.scrollIntoView({ block: 'nearest' });
  }
  function openPalette(query = '') {
    state.palette.open = true;
    state.palette.query = query;
    state.palette.active = 0;
    state.palette.confirmId = null;
    $('#palette-overlay').hidden = false;
    const input = $('#palette-input');
    input.value = query;
    renderPalette();
    setTimeout(() => input.focus(), 0);
  }
  function closePalette() {
    state.palette.open = false;
    $('#palette-overlay').hidden = true;
  }
  function movePalette(delta) {
    const n = state.palette.results.length;
    if (!n) return;
    state.palette.active = (state.palette.active + delta + n) % n;
    state.palette.confirmId = null;
    renderPalette();
  }
  function runPaletteItem(idx) {
    const c = state.palette.results[idx];
    if (!c) return;
    state.palette.active = idx;
    if (c.danger && state.palette.confirmId !== c.key) {
      state.palette.confirmId = c.key;
      renderPalette();
      return;
    }
    closePalette();
    c.run();
  }

  /* ── 导航 / 模式切换 ──────────────────────────────────────────────────── */
  function navigate(view, opts = {}) {
    if (!['workbench', 'device', 'tools', 'logs'].includes(view)) return;
    state.view = view;
    if (opts.logTab) state.logTab = opts.logTab;
    renderAll();
  }

  function setMode(key, silent, stayWorkbench) {
    if (!MODE_MAP[key]) return;
    if (state.mode === key) {
      if (!silent) toast(`当前已是 ${MODE_MAP[key].tab}`);
      if (stayWorkbench) navigate('workbench');
      return;
    }
    if (state.flash.running) { toast('正在刷写，先停止再切换模式'); return; }
    hardResetProgress();
    state.mode = key;
    state.menu = null;
    state.menuConfirm = null;
    state.pending = '';
    if (pendingTimer) { clearTimeout(pendingTimer); pendingTimer = null; }
    if (!silent) pushLog('info', `切换模式 → ${MODE_MAP[key].title}`);
    if (stayWorkbench) navigate('workbench');
    else if (state.view === 'workbench') renderWorkbench();
    else renderAll();
  }

  /* ── 引导 / 资料选择 / 检测 / 读取 ────────────────────────────────────── */
  function handleMenuPick(key, idx) {
    if (key === 'loader') {
      const item = LOADER_ITEMS[idx];
      state.menu = null;
      if (!item) return;
      if (item.value === 'official') {
        state.cloudLoader = 'official';
        pushLog('info', '已选择官方：高通骁龙芯片（自动识别）');
        toast('已切换为官方自动识别');
        renderFields();
        return;
      }
      if (state.loader.busy) return;
      startLoader(item);
      return;
    }
    const item = (MENUS[key] || [])[idx];
    if (!item) return;
    state.menu = null;
    if (key === 'programmer') {
      state.programmer = item.value;
      pushLog('info', `已选择引导文件：${item.label}`);
      toast('已选择引导文件');
    } else if (key === 'dir') {
      state.dir = item.value;
      pushLog('info', `已选择资料目录：${item.label}`);
      toast('已选择资料目录');
    } else if (key === 'port') {
      state.port = item.value;
      pushLog('info', `串口 → ${item.label}`);
      toast('串口：' + item.label);
    } else if (key === 'storage') {
      state.storage = item.value;
      pushLog('info', `存储类型 → ${item.value}`);
      toast('存储类型：' + item.value);
    } else {
      state.paths[key] = item.value;
      pushLog('info', `已选择：${item.label}`);
      toast('已选择：' + item.label);
    }
    renderFields();
    renderKv();
    renderTask();
  }

  function startLoader(entry) {
    if (state.loader.busy) return;
    if (state.loader.timer) clearInterval(state.loader.timer);
    state.loader = { busy: true, step: 0, total: entry.steps, entry, timer: null };
    state.cloudLoader = entry.label;
    pushLog('info', `开始下载云端引导：${entry.label}（${entry.sub}）`);
    renderFields();
    state.loader.timer = setInterval(() => {
      const l = state.loader;
      if (!l.busy) return;
      l.step += 1;
      if (l.step >= l.total) {
        clearInterval(l.timer);
        l.timer = null;
        l.busy = false;
        l.step = l.total;
        state.programmer = entry.file;
        state.cloudLoader = entry.label;
        pushLog('ok', `云端引导下载完成并通过校验：${entry.label}`);
        toast('引导已更新：' + entry.label);
        renderFields();
        renderKv();
        return;
      }
      renderFields();
    }, 120);
  }

  function readTable() {
    if (state.flash.running) { toast('正在刷写，暂不能读取分区表'); return; }
    const mode = state.mode;
    if (mode === 'MTK') {
      pushLog('info', '读取 MTK 分区表：解析 scatter 与存储模型…');
      setTimeout(() => {
        state.mtk.read = true;
        pushLog('ok', 'MTK 存储模型已读取：EMMC · 28 个分区 · 活跃 A 槽');
        toast('MTK 只读读数已回填');
        renderWorkbench();
      }, 450);
      return;
    }
    const m = MODE_MAP[mode];
    pushLog('info', `${m.readLabel}…`);
    setTimeout(() => {
      if (mode === 'EDL') {
        pushLog('ok', '读取完成：12 个分区（LUN0-5 合并）');
      } else if (mode === 'FB') {
        if (!state.paths.fbDir) state.paths.fbDir = 'D:\\ROM\\Xiaomi14_OS2.0.6';
        pushLog('ok', '已解析小米线刷包：flash_all.bat · 8 个分区');
      } else if (mode === 'FBD') {
        if (!state.paths.fbdDir) state.paths.fbdDir = 'D:\\ROM\\OTA_payload_extracted';
        pushLog('ok', '已解析镜像目录：7 个 .img 镜像');
      } else {
        pushLog('ok', `${m.readLabel}完成：${rowsOf(mode).length} 个分区`);
      }
      toast('分区表已更新');
      if (state.mode === mode) renderWorkbench();
      else renderWorkbenchLogs();
    }, 420);
  }

  function detectDevice(fromDevice) {
    const mode = MODE_MAP[state.mode];
    pushLog('info', fromDevice ? '重新检测：adb devices / fastboot devices…' : '正在检测设备…');
    toast('正在检测设备…');
    setTimeout(() => {
      const t = tm();
      state.device.lastCheck = t;
      if (state.view === 'device') renderDevice();
      pushLog('ok', `检测完成：OnePlus 13 在线（${fromDevice ? 'ADB' : mode.headConn}）`);
      toast('检测完成：设备在线');
    }, 420);
  }

  /* ── 全量渲染 ─────────────────────────────────────────────────────────── */
  function renderAll() {
    applyTheme();
    applyAccent();
    applyFestival();
    initPetals();
    renderTopNav();
    $$('.view').forEach((v) => v.classList.toggle('active', v.id === 'view-' + state.view));
    renderTitleStatus();
    if (state.view === 'workbench') renderWorkbench();
    else if (state.view === 'device') renderDevice();
    else if (state.view === 'tools') renderTools();
    else if (state.view === 'logs') renderLogsView();
    renderStatusbar();
    if (state.settingsOpen) renderSettings();
  }
  function renderTopNav() {
    $$('.top-nav-item[data-view]').forEach((el) => el.classList.toggle('active', el.dataset.view === state.view));
  }

  /* ── 事件：点击（统一事件委托）────────────────────────────────────────── */
  document.addEventListener('click', (e) => {
    // 点在下拉菜单外 → 关菜单
    if (!e.target.closest('.drop-wrap') && state.menu) {
      state.menu = null;
      state.menuConfirm = null;
      refreshMenus();
    }
    // 点设置/命令面板/新年问候遮罩空白处关闭
    if (e.target.id === 'overlay') { closeSettings(); return; }
    if (e.target.id === 'palette-overlay') { closePalette(); return; }
    if (e.target.id === 'ny-overlay') { closeGreeting(true); return; }

    const el = e.target.closest('[data-act]');
    if (!el) return;
    const act = el.dataset.act;

    switch (act) {
      case 'nav':
        navigate(el.dataset.view, { logTab: el.dataset.logtab });
        break;
      case 'goto-log':
        navigate('logs', { logTab: el.dataset.logtab || 'run' });
        break;
      case 'goto-mode':
        setMode(el.dataset.mode, false, true);
        break;
      case 'mode':
        setMode(el.dataset.mode);
        break;
      case 'theme-toggle':
        state.theme = state.theme === 'light' ? 'dark' : 'light';
        applyTheme();
        if (state.settingsOpen) renderSettings();
        break;
      case 'palette-open':
        openPalette();
        break;
      case 'palette-run':
        runPaletteItem(Number(el.dataset.idx));
        break;
      case 'win': {
        const map = { min: '最小化窗口（原型示意）', max: '最大化 / 还原（原型示意）', close: '关闭窗口（原型示意）' };
        toast(map[el.dataset.win] || '窗口操作（原型示意）');
        break;
      }
      case 'settings-open':
        openSettings();
        break;
      case 'settings-close':
        closeSettings();
        break;
      case 'set-theme':
        state.theme = el.dataset.value;
        applyTheme();
        renderSettings();
        setSheetStatus(`主题 → ${state.theme === 'dark' ? '深色' : '浅色'}（已保存）`);
        break;
      case 'set-accent': {
        state.accent = el.dataset.value;
        applyAccent();
        const name = (ACCENTS.find((a) => a.key === state.accent) || {}).name || state.accent;
        renderSettings();
        setSheetStatus(`主题色 → ${name}（已保存）`);
        break;
      }
      case 'custom-accent':
        setSheetStatus('自定义主题色：调用 Windows 原生取色器（原型示意）');
        toast('自定义取色器为系统原生对话框');
        break;
      case 'set-festival':
        state.festival = el.dataset.value === 'classic' ? 'classic' : 'newyear';
        applyFestival();
        if (state.festival === 'newyear') initPetals();
        renderSettings();
        setSheetStatus(`新年外观 → ${state.festival === 'newyear' ? '新年版' : '标准版'}（已保存）`);
        break;
      case 'open-greeting':
        closeSettings();
        openGreeting();
        break;
      case 'newyear-close':
        closeGreeting(true);
        break;
      case 'ny-toggle-dontshow': {
        const b = $('#ny-dont-box');
        if (b) b.classList.toggle('on');
        el.setAttribute('aria-pressed', b && b.classList.contains('on') ? 'true' : 'false');
        break;
      }
      case 'set-baud':
        state.settings.baud = el.dataset.value;
        state.baud = el.dataset.value;
        renderSettings();
        renderStatusbar();
        setSheetStatus(`MTK 串口波特率 → ${state.baud}（已保存）`);
        break;
      case 'toggle-setting': {
        const labels = { compat: '兼容模式', verify: '写后回读校验', confirmDanger: '危险操作二次确认', envReport: '环境检测上报' };
        const k = el.dataset.key;
        state.settings[k] = !state.settings[k];
        renderSettings();
        setSheetStatus(`${labels[k]} → ${state.settings[k] ? '开' : '关'}（已保存）`);
        break;
      }
      case 'check-update':
        state.settings.checking = true;
        renderSettings();
        setSheetStatus('检查更新中…');
        setTimeout(() => {
          state.settings.checking = false;
          if (state.settingsOpen) renderSettings();
          setSheetStatus('检查更新：当前已是最新版本');
          pushLog('info', '检查更新：当前已是最新版本 1.0.0-beta.11');
          toast('已是最新版本');
        }, 600);
        break;
      case 'apply-update':
        setSheetStatus('当前已是最新版本，无需更新');
        toast('已是最新版本');
        break;
      case 'open-auth':
        pushLog('info', '已打开授权管理（VIP 签名）');
        toast('已打开授权管理（原型示意）');
        break;
      case 'open-logs-dir':
      case 'export-diag':
      case 'upload-log':
        runCmd(act);
        break;
      case 'menu-toggle': {
        const key = el.dataset.menu;
        if (key === 'loader' && state.loader.busy) return;
        state.menu = state.menu === key ? null : key;
        state.menuConfirm = null;
        refreshMenus();
        break;
      }
      case 'menupick': {
        const key = el.dataset.menu;
        const item = (MENU_BAR[key] || { items: [] }).items[Number(el.dataset.idx)];
        if (!item || item.g) break;
        const ck = key + '|' + el.dataset.idx;
        if (item.danger && state.menuConfirm !== ck) {
          state.menuConfirm = ck;
          renderMenuBar();
          break;
        }
        state.menu = null;
        state.menuConfirm = null;
        renderMenuBar();
        if (item.action === 'goto-log') navigate('logs', { logTab: 'run' });
        else if (item.action === 'palette') openPalette();
        else if (item.cmd) runCmd(item.cmd);
        break;
      }
      case 'menu-pick':
        handleMenuPick(el.dataset.menu, Number(el.dataset.idx));
        break;
      case 'op':
        runOp(el.dataset.label);
        break;
      case 'dir-auto':
        state.dir = 'D:\\ROM\\OnePlus13_ColorOS15_A.52';
        state.menu = null;
        pushLog('info', '自动识别：已找到 rawprogram0.xml 与 11 个镜像');
        toast('已自动识别资料目录');
        renderFields();
        break;
      case 'opt':
        state.opts[el.dataset.key] = !state.opts[el.dataset.key];
        el.classList.toggle('on', state.opts[el.dataset.key]);
        break;
      case 'check-all': {
        resetIfIdle();
        const rows = rowsOf(state.mode).filter((r) => !r.disabled);
        const allOn = rows.length > 0 && rows.every((r) => r.checked);
        rows.forEach((r) => setRowChecked(r, !allOn));
        renderRows();
        renderTask();
        break;
      }
      case 'select-all': {
        resetIfIdle();
        rowsOf(state.mode).forEach((r) => { if (!r.disabled) setRowChecked(r, true); });
        renderRows();
        renderTask();
        break;
      }
      case 'clear-all':
        resetIfIdle();
        rowsOf(state.mode).forEach((r) => setRowChecked(r, false));
        renderRows();
        renderTask();
        break;
      case 'row': {
        const r = rowsOf(state.mode)[Number(el.dataset.i)];
        if (!r) break;
        if (r.disabled) { toast('目录中没有同名镜像，无法勾选'); break; }
        resetIfIdle();
        setRowChecked(r, !r.checked);
        renderRows();
        renderTask();
        break;
      }
      case 'read-table':
        readTable();
        break;
      case 'detect':
        detectDevice(false);
        break;
      case 'flash':
        startFlash();
        break;
      case 'stop':
        stopFlash();
        break;
      case 'backup':
        backupSelected();
        break;
      case 'device-recheck':
        detectDevice(true);
        break;
      case 'cmd':
        runCmd(el.dataset.cmd);
        break;
      case 'log-tab':
        state.logTab = el.dataset.tab;
        renderAll();
        break;
      case 'log-filter':
        state.logFilter = el.dataset.filter;
        renderLogsView();
        break;
      case 'logs-refresh':
        pushLog('info', `已刷新${state.logTab === 'cloud' ? '云端' : '本地'}刷机记录`);
        toast('已刷新');
        renderLogsView();
        break;
      case 'logs-export':
        pushLog('ok', '已导出刷机记录：flash-history.csv');
        toast('已导出 CSV');
        break;
      case 'log-copy':
        pushLog('info', '已复制全部日志到剪贴板');
        toast('已复制全部日志');
        break;
      case 'log-clear':
        state.logs = [];
        renderWorkbenchLogs();
        renderLogsView();
        toast('日志已清空');
        break;
      case 'log-export':
        pushLog('ok', '操作日志已导出到桌面：kun-operation-log.txt');
        toast('操作日志已导出');
        break;
      default:
        break;
    }
  });

  /* ── 事件：输入 / 键盘 ────────────────────────────────────────────────── */
  document.addEventListener('input', (e) => {
    if (e.target.id === 'palette-input') {
      state.palette.query = e.target.value;
      state.palette.active = 0;
      state.palette.confirmId = null;
      renderPalette();
    }
  });

  document.addEventListener('change', (e) => {
    if (e.target.id === 'font-select') {
      const label = e.target.options[e.target.selectedIndex].text;
      setSheetStatus(`界面字体 → ${label}（已保存）`);
    }
  });

  document.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      if (state.palette.open) closePalette(); else openPalette();
      return;
    }
    if (state.palette.open) {
      if (e.key === 'Escape') { e.preventDefault(); closePalette(); }
      else if (e.key === 'ArrowDown') { e.preventDefault(); movePalette(1); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); movePalette(-1); }
      else if (e.key === 'Enter') { e.preventDefault(); runPaletteItem(state.palette.active); }
      return;
    }
    if (e.key === 'Escape') {
      if (!$('#ny-overlay').hidden) {
        closeGreeting(true);
      } else if (state.menu) {
        state.menu = null;
        state.menuConfirm = null;
        refreshMenus();
      } else if (state.settingsOpen) {
        closeSettings();
      }
    }
  });

  /* ── URL 参数（截图/评审用）───────────────────────────────────────────── */
  function applyUrlParams() {
    const p = new URLSearchParams(location.search);
    if (p.get('theme') === 'dark') state.theme = 'dark';
    if (ACCENTS.some((a) => a.key === p.get('accent'))) state.accent = p.get('accent');
    if (['workbench', 'device', 'tools', 'logs'].includes(p.get('view'))) state.view = p.get('view');
    if (MODE_MAP[p.get('mode')]) state.mode = p.get('mode');
    if (['local', 'cloud', 'run'].includes(p.get('logtab'))) state.logTab = p.get('logtab');
    if (p.get('mtkread') === '1') state.mtk.read = true;
    if (p.get('logtab') === 'run' && p.get('filter')) state.logFilter = p.get('filter');
    if (MENU_BAR[p.get('menu')]) state.menu = p.get('menu');
    if (p.get('festival') === 'classic' || p.get('festival') === '0') state.festival = 'classic';
    if (p.get('festival') === 'newyear' || p.get('festival') === '1') state.festival = 'newyear';
  }

  /* ── 启动 ─────────────────────────────────────────────────────────────── */
  applyUrlParams();
  renderAll();
  const params = new URLSearchParams(location.search);
  if (params.get('firework') === '1') {
    const fw = $('#fest-firework');
    if (fw) fw.classList.add('show');
  }
  if (params.get('settings') === '1') openSettings();
  if (params.get('settings') === '1' && params.get('settingsscroll') === '1') {
    const body = $('#sheet-body');
    body.scrollTop = body.scrollHeight;
  }
  if (params.get('palette') === '1') openPalette(params.get('q') || '');
  if (params.get('greeting') === '1') openGreeting();
  else if (params.get('greeting') !== '0' && state.festival === 'newyear' && !greetedFlag()) {
    openGreeting();
  }
})();
