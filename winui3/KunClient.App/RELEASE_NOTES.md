# KunClient 3.0.0 更新日志
2026-11-15

高通 EDL 线刷工具，Android 全线刷机必备。

一、全新界面
· 全套界面基于 WinUI 3 重写：更清爽，文字更清晰
· 支持浅色 / 深色 / 跟随系统三种主题，一键切换
· 登录支持：密码、密钥、邮箱验证码三种方式

二、刷机更安心
· 刷写前自动备份：先抽走要覆盖的分区到桌面
· 刷机历史自动保存：设置 → 诊断与历史 随时可查
· 一键刷机：自动跳过 userdata，保留数据
· 修复 WinAppRuntime 导致的偶发闪退问题

三、顺手的细节
· Ctrl+K 命令面板：直达任何页面
· Ctrl+T 快速切换深浅主题
· 设置全部真实生效并保存

四、引擎
· EDL：串口直连、读 GPT、备份、擦除、写入、重启，链路完整；Qt-free 原生引擎（Sahara/Firehose/GptParser/DynamicSuper/SystemVersionReader）已全部内置
· EDL 原生通道（KUN_EDL_NATIVE=1）：Sahara 唤醒/握手、Programmer 上传、Firehose Configure、getstorageinfo、GPT 读取/解析、分区备份/写入/擦除/重启、OPPO VIP 五步握手（Digest→Verify→Sign→SHA-256→Configure）、读版本（super 分区动态元数据 / system_a 物理分区 → build.prop → Android 版本 / 安全补丁 / 指纹）
· XML 一键刷入：选择 rawprogram*.xml（可多选）→ 自动解析稀疏镜像 / NUM_DISK_SECTORS 动态扇区 / 动态 super → 一键刷写；自动跳过保护分区；Patch XML（DISK）自动应用；可生成 rawprogram 备份 XML
· 普通通道（默认）：与旧版一致的 C# 托管引擎；设置 KUN_EDL_NATIVE=1 可切换到原生引擎
· MTK：BROM→DA→XFlash 协议已移植（首测待真机）
· 设备主页：ADB/Fastboot 检测 + 型号 / Android / 安全补丁 / 电量 / 存储 / Root，6 格实时信息一目了然；快捷指令卡可一键下发 / 复制常用 adb/fastboot 命令
· 深色/浅色主题即时切换，全部使用 Remind 资源；应用设置写入可自动回落到可写目录

敬请期待真机联调版。
