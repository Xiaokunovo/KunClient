import { Reveal } from "./3d/Reveal";
import { CAPS } from "@/lib/data";

/**
 * 能力速览（方向 A 仪器稿）。
 *
 * 六格「编号 / 协议名 / 一句话」。整块是一张 2px 实线表，格与格之间用 1px 分隔线
 * （由 grid gap + 容器底色生成，改列数不必重算 nth-child 边框）——
 * 与下一节的三块模块形成「速览 → 全景」的层级。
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
              从最底层的 9008 写入，到最表层的投屏操作 —— 整条链路收在同一个界面里，
              不用在几个工具之间来回倒固件。
            </p>
          </div>
        </Reveal>

        <Reveal delay={0.08}>
          <div className="caps-grid">
            {CAPS.map((c) => (
              <article className="cap" key={c.no}>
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
