# Vue Bits 组件来源

本目录下的 `.vue` 文件来自开源项目 **Vue Bits**（React Bits 的官方 Vue 版本）：

- 官网：https://vue-bits.dev
- 仓库：https://github.com/DavidHDev/vue-bits

组件按「复制进项目、可自由修改」的方式引入。官网使用的组件：

| 文件 | 类别 | 用途 |
| --- | --- | --- |
| `Threads.vue` | Backgrounds | 首屏丝线背景 |
| `Aurora.vue` | Backgrounds | 界面一览区的极光背景 |
| `Beams.vue` | Backgrounds | 数据带 / 下载区的光束背景 |
| `SplitText.vue` | TextAnimations | 首屏与章节标题逐字揭示 |
| `BlurText.vue` | TextAnimations | 首屏副文案模糊入场 |
| `ShinyText.vue` | TextAnimations | 版本胶囊 / 强调标签流光 |
| `CountUp.vue` | TextAnimations | 数据带数字滚轮 |
| `GradientText.vue` | TextAnimations | 页脚品牌渐变字 |
| `ScrollReveal.vue` | TextAnimations | 界面一览标题滚动揭示 |
| `SpotlightCard.vue` | Components | 能力 / 模块 / 定价 / 团队卡片 |
| `TiltedCard.vue` | Components | 首屏截图 3D 倾斜 |
| `AnimatedContent.vue` | Animations | 区块滚动入场 |
| `GlareHover.vue` | Animations | 截图窗口高光扫过 |
| `LogoLoop.vue` | Animations | 协议跑马灯 |
| `StarBorder.vue` | Animations | 主 CTA 星轨描边按钮 |
| `ClickSpark.vue` | Animations | 全站点击星火 |
| `FadeContent.vue` | Animations | 局部淡入容器 |

## 浅色主题适配

页面同时提供浅色「晨光暖纸」（默认，`<html data-theme="light">`）与深色「熔金暗夜」两套主题
（切换逻辑见 `src/composables/useTheme.ts` 与 `ThemeToggle.vue`）：

- 有 `theme: 'dark' | 'light'` 属性的组件（`SpotlightCard`、`StarBorder`）直接按当前主题传参，
  使用 Vue Bits 原生的 light 调色板（更低的光斑强度 / 更柔和的描边）。
- 其余组件保持原样：画布类（Threads / Aurora / Beams）与文字类（ShinyText / GradientText / ClickSpark）
  由宿主组件按主题切换配色，纯 CSS 部分（Threads 混合模式、GradientText 透明度等）在 `global.css` 的浅色段覆盖。
- 需要新增主题相关颜色时，优先使用 `global.css` 中 `html[data-theme="light"]` 下的 CSS 变量，
  不要在组件里硬编码第二套色值。
