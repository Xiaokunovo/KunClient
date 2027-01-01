import { Reveal } from "./3d/Reveal";
import { CAPS } from "@/lib/data";

/**
 * 能力速览（apple.com 式）。
 *
 * Apple 的「技术规格摘要」网格：无边框、无阴影，靠 #f5f5f7 的浅灰卡片
 * 与 18px 间距分隔；每格左上协议名（蓝色小字）、右上编号（等宽灰），
 * 中间一句粗体短标题，下面两行说明。
 *
 * 动效：六格以 70ms 一档错峰上浮；悬停时卡片抬起 4px、阴影加深、协议名变实色。
 */
export function Capabilities() {
  return (
    <section className="sec sec-soft" id="caps">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow"><i>01</i>能力速览</span>
            <h2 className="h-section">十七个页面，收进一个窗口</h2>
            <p className="lede">
              从最底层的 9008 / BROM 写入，到最表层的投屏操作 —— 整条链路收在同一个界面里，
              不用在几个工具之间来回倒固件。1.0.15 正式版全新 2027 新岁雅致界面，浅色 / 深色双主题。
            </p>
          </div>
        </Reveal>

        <Reveal delay={0.08}>
          <div className="caps-grid">
            {CAPS.map((c, i) => (
              <article className="cap glass" key={c.no} style={{ "--i": i } as React.CSSProperties}>
                <div className="cap-top">
                  <span className="cap-proto">{c.proto}</span>
                  <span className="cap-no">{c.no}</span>
                </div>
                <h3>{c.title}</h3>
                <p>{c.desc}</p>
              </article>
            ))}
          </div>
        </Reveal>
      </div>
    </section>
  );
}
