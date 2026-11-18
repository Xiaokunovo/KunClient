import { CONSOLE_URL, stageCopy, type SiteInfo, type VersionInfo } from "@/lib/data";

interface HeroProps {
  info: VersionInfo;
  site: SiteInfo;
}

/**
 * 首屏（v7，与客户端一致）。
 *
 * 🔴 2026-11-17 第二版。上一版首屏右侧是「仪器读数卡 / 能力概览卡」，
 *    用户评价「好丑」—— 根因是自造了一套 brutalist 视觉（粗黑框、硬投影、荧光黄），
 *    与真实产品完全脱节，而且没有一张真图。
 *
 * 本版：**左侧一句话 + 右侧真实界面截图**。截图由客户端自带的截图探针生成
 * （KunClient.exe --screenshot，见 src/cpp/main.cpp），保证所见即所得：
 *     public/shots/device-home.png  ← DeviceHome 页
 * 图片换版时重跑脚本即可，不要手绘假 UI。
 *
 * 下载关闭时（site.downloadEnabled === false）不渲染任何下载入口与版本号。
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

            <h1 className="h-display">
              把设备
              <br />
              从<span className="u">砖</span>里救回来
            </h1>

            <p className="hero-tag">QUALCOMM · MEDIATEK / EDL · FASTBOOT · BROM</p>

            <p className="hero-sub">
              接上设备后自动判断它处在 ADB、Fastboot 还是 EDL 9008，联发科机型走 BROM。
              读分区表、勾选分区、解析固件、写入并复位 —— 全在同一个窗口里，
              每一步都留下可保存的日志。
            </p>

            <div className="hero-cta">
              {open ? (
                <a href={info.downloadUrl} className="btn btn-primary btn-lg" target="_blank" rel="noreferrer">
                  加入 QQ 群获取 · v{info.version}
                  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M12 4v11m0 0l-4-4m4 4l4-4M4 20h16" />
                  </svg>
                </a>
              ) : (
                <span className="btn btn-muted btn-lg" aria-disabled="true">内测中 · 暂不开放下载</span>
              )}
              <a href={CONSOLE_URL} className={open ? "btn btn-lg" : "btn btn-primary btn-lg"}>
                进入控制台
              </a>
            </div>

            <p className="hero-note">单文件免安装 · Windows 10 / 11 64 位 · 无需额外运行时</p>
          </div>

          {/* 真实截图：由客户端 --screenshot 探针生成，不是手绘 mockup。
              加 loading/eager 是因为它在首屏，别让它参与懒加载排队。 */}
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
        <div className="wrap">
          <div className="proto-in">
            <div className="proto-c"><b>EDL 9008</b><span>高通底层写入</span></div>
            <div className="proto-c"><b>FASTBOOT</b><span>槽位识别与快刷</span></div>
            <div className="proto-c"><b>MTK BROM</b><span>联发科刷写通道</span></div>
            <div className="proto-c"><b>ADB</b><span>应用 / 文件 / 命令行</span></div>
            <div className="proto-c"><b>OFP · OPS</b><span>欧加线刷固件</span></div>
            <div className="proto-c"><b>SCATTER</b><span>MTK 分区布局</span></div>
          </div>
        </div>
      </div>
    </section>
  );
}
