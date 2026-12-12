"use client";

import { useEffect, useState } from "react";
import { CONSOLE_URL, stageCopy, type SiteInfo, type VersionInfo } from "@/lib/data";
import { Parallax } from "./3d/Parallax";
import { RevealTitle } from "./3d/RevealTitle";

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
 * 动效（Apple 发布会页的开场节奏）：
 *   ① 标题逐词浮现（8px 上浮 + 淡入，每词 28ms 错峰）
 *   ② 徽标 / 副标题 / 按钮依次跟进（60ms 一档）
 *   ③ 整屏内容进入时整体上浮一次
 *   ④ 截图随视差缓慢上移，产生「产品从页面里浮出来」的深度感
 *   ⑤ 顶部蓝色径向光做 14s 的极缓慢呼吸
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
            <span className={`hero-pill hero-enter-item${open ? "" : " closed"}`} style={{ "--i": 0 } as React.CSSProperties}>
              <i className="dot" />
              {open ? `v${info.version} · ${copy.pill}` : "内测中 · 暂不开放下载"}
            </span>

            <h1 className="hero-enter-item" style={{ "--i": 1 } as React.CSSProperties}>
              <RevealTitle text="把设备" />
              <br />
              <RevealTitle text="从砖里救回来" />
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

            <p className="hero-note hero-enter-item" style={{ "--i": 5 } as React.CSSProperties}>
              单文件免安装 · Windows 10 / 11 64 位 · 无需额外运行时
            </p>
          </div>

          <Parallax className="hero-visual" speed={0.1}>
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
