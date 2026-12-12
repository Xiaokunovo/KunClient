import { CONSOLE_URL, stageCopy, type SiteInfo, type VersionInfo } from "@/lib/data";

interface HeroProps {
  info: VersionInfo;
  site: SiteInfo;
}

/**
 * 首屏（apple.com 式）。
 *
 * 版式：**居中单栏**。Apple 的产品页首屏从不做左右分栏——
 * 一句话标题、一句副标题、两个 CTA，然后产品图整宽登场，让图自己说话。
 *
 * 结构：
 *   · 深色背景 + 顶部一层极淡的蓝色径向光（不是渐变块，是打光）
 *   · 徽标胶囊（版本 + 免费版）
 *   · 超大标题，关键词用蓝->青渐变填充（Apple 的 "Pro" 常用这种处理）
 *   · 副标题 21px、最大 640px 宽
 *   · 两个胶囊按钮：主按钮实心蓝、次按钮描边
 *   · 真实截图整宽，圆角只有上半部分，下沿被视口"切掉"——这是 Apple 常用的
 *     「产品从页面里溢出来」的手法
 *   · 六格协议条收口
 *
 * 🔴 截图必须来自客户端 --screenshot 探针，不要手绘 mockup。
 * 🔴 下载关闭时（site.downloadEnabled === false）不渲染任何下载入口与版本号。
 */
export function Hero({ info, site }: HeroProps) {
  const copy = stageCopy(site);
  const open = site.downloadEnabled !== false;

  return (
    <section className="hero" id="top">
      <div className="wrap">
        <div className="hero-inner">
          <div className="hero-copy">
            <span className={`hero-pill${open ? "" : " closed"}`}>
              <i className="dot" />
              {open ? `v${info.version} · ${copy.pill}` : "内测中 · 暂不开放下载"}
            </span>

            <h1>
              把设备
              <br />
              从<span className="u">砖</span>里救回来
            </h1>

            <p className="hero-tag">Qualcomm · MediaTek / EDL · Fastboot · BROM</p>

            <p className="hero-sub">
              接上设备后自动判断它处在 ADB、Fastboot 还是 EDL 9008，联发科机型走 BROM。
              读分区表、勾选分区、解析固件、写入并复位 —— 全在同一个窗口里。
            </p>

            <div className="hero-cta">
              {open ? (
                <a href={info.downloadUrl} className="btn solid lg" target="_blank" rel="noreferrer">
                  加入 QQ 群获取
                </a>
              ) : (
                <span className="btn muted lg" aria-disabled="true">内测中 · 暂不开放下载</span>
              )}
              <a href={CONSOLE_URL} className={open ? "btn lg" : "btn solid lg"}>
                进入控制台
                <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M9 6l6 6-6 6" />
                </svg>
              </a>
            </div>

            <p className="hero-note">单文件免安装 · Windows 10 / 11 64 位 · 无需额外运行时</p>
          </div>

          <div className="hero-visual">
            <div className="hero-shot">
              <img
                src="/shots/device-home.png"
                alt="KunClient 设备主页界面：左侧导航、中间设备读数与就绪检查、右侧最近刷机记录"
                width={1280}
                height={820}
                loading="eager"
                fetchPriority="high"
              />
            </div>
            <p className="hero-caption">设备主页 · v{open ? info.version : "3.1.3"} 实际界面</p>
          </div>
        </div>
      </div>

      <div className="proto">
        <div className="proto-in">
          <div className="proto-c"><b>EDL 9008</b><span>高通底层写入</span></div>
          <div className="proto-c"><b>FASTBOOT</b><span>槽位识别与快刷</span></div>
          <div className="proto-c"><b>MTK BROM</b><span>联发科刷写通道</span></div>
          <div className="proto-c"><b>ADB</b><span>应用 / 文件 / 命令行</span></div>
          <div className="proto-c"><b>OFP · OPS</b><span>欧加线刷固件</span></div>
          <div className="proto-c"><b>SCATTER</b><span>MTK 分区布局</span></div>
        </div>
      </div>
    </section>
  );
}
