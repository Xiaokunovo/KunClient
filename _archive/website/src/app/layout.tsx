import type { Metadata, Viewport } from "next";
import "./globals.css";
import { ScrollProgress } from "@/components/ScrollProgress";
import { ToTop } from "@/components/ToTop";
import { PageTransition } from "@/components/PageTransition";
import { GlassCards } from "@/components/3d/GlassCards";
export const metadata: Metadata = {
  title: "KunClient - 高通 / 联发科刷机工具",
  description: "KunClient 是面向高通与联发科设备的刷机工具，支持 ADB / Fastboot / EDL 9008 / MTK BROM，欧加与小米线刷、可视分区管理与投屏控制。",
  keywords: ["KunClient", "刷机工具", "高通刷机", "联发科刷机", "MTK", "EDL", "9008", "Fastboot", "OFP", "救砖"],
  icons: { icon: "/favicon.ico" },
  openGraph: {
    title: "KunClient - 高通 / 联发科刷机工具",
    description: "支持 ADB / Fastboot / EDL / MTK BROM 多模式刷写的免费工具：登录账号后全部功能开放，无订阅与付费墙。",
    type: "website",
  },
};

export const viewport: Viewport = {
  width: "device-width",
  initialScale: 1,
  themeColor: "#f2f2ee",
};

export default function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  return (
    <html lang="zh-CN" suppressHydrationWarning>
      <head>
        {/* 磨砂玻璃单独走 public/ 下的原生 CSS —— Next 的压缩器会丢掉未加前缀的
            backdrop-filter，导致导航磨砂实际不生效。详见 public/css/frost.css 头注。 */}
        <link rel="stylesheet" href="/css/frost.css" />
      </head>
      <body>
        {/* 🔴 入场动画的初始隐藏态写在 `.js .rv` 下，这个类必须**在首帧之前**加上：
            否则会先画出完整内容、再瞬间消失、再淡入（白闪一下）。
            脚本被禁用时没有 .js，内容默认可见 —— 不需要 noscript 兜底。 */}
        <script
          dangerouslySetInnerHTML={{ __html: "document.documentElement.classList.add('js')" }}
        />
        <ScrollProgress />
        <PageTransition />
        {/* 整页磨砂玻璃的「底」：环境光层。
            backdrop-filter 模糊的是元素背后已画好的东西 —— 背后若是纯色，
            模糊结果与原色相同，玻璃就等于没做。这层带颜色的环境光铺在页面内容之下，
            各区块的半透明表面才能真的折射出光。
            不参与滚动（fixed），内容滚过去时底色稳定。 */}
        <div className="page-ambient" aria-hidden="true" />
        {/* 磨砂玻璃卡片的指针层：光斑跟随 + 边缘提亮 + ≤4° 倾斜。
            事件委托挂在 document 上，新增 .glass 卡片自动生效。 */}
        <GlassCards />
        {children}
        <ToTop />
      </body>
    </html>
  );
}
