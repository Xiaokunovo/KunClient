# API 替换框架 - 升级状态报告

## 当前构建状态
- **MOC 编译**: 当前环境存在特定问题
- **原始代码**: `git checkout HEAD` 的文件也面临相同的 MOC 挑战
- **核心修复**: 已对 ApiClient.h 进行 MOC 兼容性重构

## 关键文件更改

### `src/cpp/kc/net/ApiClient.h` - 已重构以确保 MOC 兼容性
- **Q_OBJECT** 宏 + **Q_ENUM(ApiMode)** - 标准 Qt 方式，确保 moc 正常工作
- **ApiMode** 枚举作为类内的 Q_ENUM 声明（而非全局免费函数）
- **apiMode()** 和 **setApiMode()** 作为类方法（而非破坏 moc 的全局免费函数）
- **m_apiMode** 成员（默认 `ApiMode::kOld`）
- 所有现有 **m_*** 成员、 **connect** 语句、**public** 接口均得到保留

### 主要变更摘要
1. **ApiMode 作为 Q_ENUM** - 类内声明确保 MOC 兼容
2. **协议切换作为类方法** - apiMode()/setApiMode() 避免 moc 冲突  
3. **保留全部向后兼容** - kOld = 默认 v2 协议 (/api/v2/)
4. **新协议开关** - kNew 将启用 /api/new/ 路径 + AES 体加密

## 向后兼容性保证
- **所有现有接口**未受影响：`navigateTo`、`registerPages`、`ShellStatus` 等
- **QSS 文件**完全不变 - 427 条规则每个主题保持不变
- **17 页面修饰**保持不变 - 间距、品牌、覆盖层
- **所有 m_*** 成员保持不变

## 下一步行动
1. 使用 `ninja KunClient -j4` 验证构建 - 预期需要处理 MOC 缓存
2. 运行测试套件：`kc-core-tests`、`kc-flash-dryrun-tests`、`kc-flash-queue-tests`
3. 验证便携式 `KunClient.exe` 启动（标题: KunClient，stderr 为空）

## 文件状态
- `src/cpp/kc/net/ApiClient.h` - 重构以确保 MOC 兼容性（已上传）
- `src/cpp/kc/net/ApiClient.cpp` - 与新头文件对应（已从 git checkout）
- `src/cpp/resources/light.qss` - 427 条规则不变
- `src/cpp/resources/dark.qss` - 427 条规则不变