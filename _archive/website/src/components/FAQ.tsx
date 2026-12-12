"use client";

import { useState } from "react";
import { Reveal } from "./3d/Reveal";
import { FAQ as FAQ_DATA, stageFaqs, type SiteInfo } from "@/lib/data";

/**
 * 常见问题（apple.com 式）。
 *
 * Apple 的 FAQ 是「无卡片」的：一条发丝线分隔一个问题，
 * 问题 19px 半粗、答案 16px 灰字，箭头在右侧、展开时 180° 旋转。
 * 编号是可选的 —— 这里保留，因为它让长列表更好扫。
 *
 * 动效：展开用 grid-template-rows 0fr→1fr（高度自适应，不用 JS 测高），
 * 箭头旋转，答案文字带 120ms 延迟的淡入。
 */
export function FAQ({ site }: { site: SiteInfo }) {
  const [open, setOpen] = useState<number | null>(0);
  const items = [...stageFaqs(site), ...FAQ_DATA];

  return (
    <section id="faq" className="sec">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow"><i>07</i>常见问题</span>
            <h2 className="h-section">使用前先看这里</h2>
          </div>
        </Reveal>

        <Reveal delay={0.06}>
          <div className="faq-list">
            {items.map((f, i) => (
              <div className={`faq-item${open === i ? " open" : ""}`} key={f.q}>
                <button
                  type="button"
                  className="faq-q"
                  aria-expanded={open === i}
                  onClick={() => setOpen(open === i ? null : i)}
                >
                  <span className="qno">{String(i + 1).padStart(2, "0")}</span>
                  <span className="qt">{f.q}</span>
                  <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
                    <path d="M6 9l6 6 6-6" />
                  </svg>
                </button>
                <div className="faq-a">
                  <div>
                    <p>{f.a}</p>
                  </div>
                </div>
              </div>
            ))}
          </div>
        </Reveal>
      </div>
    </section>
  );
}
