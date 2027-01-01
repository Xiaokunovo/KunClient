"use client";

import { CONSOLE_URL, stageCopy, type SiteInfo, type VersionInfo } from "@/lib/data";
import { Parallax } from "./3d/Parallax";
import { RevealTitle } from "./3d/RevealTitle";

interface HeroProps {
  info: VersionInfo;
  site: SiteInfo;
}

/** 折枝梅花：新岁雅致风的背景装饰（纯线条，不抢截图的主角位置）。 */
function Blossom({ x, y, s = 1, o = 0.32 }: { x: number; y: number; s?: number; o?: number }) {
  return (
    <g transform={`translate(${x} ${y}) scale(${s})`} opacity={o}>
      {[0, 72, 144, 216, 288].map((a) => (
        <ellipse key={a} cx="0" cy="-8" rx="4.2" ry="7.2" transform={`rotate(${a})`} fill="#b93327" />
      ))}
      <circle cx="0" cy="0" r="2.2" fill="#a67c3d" />
    </g>
  );
}

/**
 * 首屏（2027 新岁雅致风）。
 *
 * 版式：左文案 / 右实机截图的双栏；暖纸底 + 回纹格 + 朱红「新岁」印章 + 折枝梅花。
 * 文案、版本口径与下载开关逻辑与旧版一致。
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
        <div className="hero-inner hero-enter">
          <div className="hero-copy">
            <span className="hero-seal" aria-hidden="true">新岁</span>

            <div className="hero-kicker hero-enter-item" style={{ "--i": 0 } as React.CSSProperties}>
              <span className={`hero-pill${open ? "" : " closed"}`}>
                <i className="dot" />
                {open ? `v${info.version} · ${copy.pill}` : "内测中 · 暂不开放下载"}
              </span>
              <span className="hero-fest">2027 · 新岁启封</span>
            </div>

            <h1 className="hero-enter-item" style={{ "--i": 1 } as React.CSSProperties}>
              <RevealTitle text="把设备" />
              <br />
              <span className="hero-line2">从<em className="u">砖</em>里救回来</span>
            </h1>

            <p className="hero-tag hero-enter-item" style={{ "--i": 2 } as React.CSSProperties}>
              Qualcomm · MediaTek / EDL · Fastboot · BROM
            </p>

            <p className="hero-sub hero-enter-item" style={{ "--i": 3 } as React.CSSProperties}>
              接上设备后自动判断它处在 ADB、Fastboot 还是 EDL 9008，联发科机型走 BROM。
              读分区表、勾选分区、解析固件、写入并复位 —— 全在同一个窗口里。
            </p>

            <div className="hero-cta hero-enter-item" style={{ "--i": 4 } as React.CSSProperties}>
              {open ? (
                <a href={info.downloadUrl} className="btn solid lg" target="_blank" rel="noreferrer">
                  加入 QQ 群获取
                  <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M5 12h14M13 6l6 6-6 6" />
                  </svg>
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
              <a href="#plans" className="btn ghost lg">查看订阅方案</a>
            </div>

            <p className="hero-note hero-enter-item" style={{ "--i": 5 } as React.CSSProperties}>
              单文件约 35.5 MB · Windows 10 / 11 64 位 · 无需额外运行时 · 订阅解锁全部功能
            </p>
          </div>

          <Parallax className="hero-visual" speed={0.1}>
            <svg className="hero-branch" viewBox="0 0 240 240" fill="none" aria-hidden="true">
              <g stroke="#a67c3d" strokeWidth="1.5" strokeLinecap="round" opacity="0.55">
                <path d="M234 12c-38 10-70 28-94 52-26 26-44 50-50 80" />
                <path d="M140 64c-14-16-30-26-50-32" />
                <path d="M116 102c-18-4-34-2-48 8" />
                <path d="M90 144c-6 16-4 30 4 44" />
                <path d="M170 42c10 14 14 30 12 46" />
              </g>
              <Blossom x={140} y={64} s={1} o={0.34} />
              <Blossom x={90} y={32} s={0.82} o={0.28} />
              <Blossom x={68} y={110} s={0.78} o={0.26} />
              <Blossom x={94} y={188} s={0.72} o={0.24} />
              <Blossom x={182} y={88} s={0.86} o={0.3} />
              <Blossom x={152} y={16} s={0.6} o={0.2} />
            </svg>

            <div className="hero-shot">
              <img
                src="/shots/device-home.png?v=1.0.0-real1"
                alt="KunClient 1.0.15 设备主页：本机设备、Bootloader、就绪检查、最近刷机记录与执行日志"
                width={1280}
                height={800}
                loading="eager"
                fetchPriority="high"
              />
            </div>
            <p className="hero-caption">设备主页 · v{open ? info.version : "1.0.15"} 实际界面</p>
          </Parallax>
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
