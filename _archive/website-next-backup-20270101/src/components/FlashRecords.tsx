import { Reveal } from "./3d/Reveal";
import { FLASH_FEATURES, type SiteInfo } from "@/lib/data";

interface FlashRecordsProps {
  site: SiteInfo;
}

/**
 * 刷机记录（apple.com 式）。
 *
 * 说明白一件事：**刷机记录只支持 Rust 客户端**。
 *
 * 背景（2026-12-12 用户要求）：刷机记录是「这台设备刷过什么」的可信回溯，
 * Rust 客户端在每次刷机 / 擦除后会自动上报；C++ 客户端没有这个上报点，
 * 服务端也做了硬闸门（非 Rust 来源一律拒收），所以记录表里只有 Rust 客户端的数据。
 *
 * 版式沿用 Apple 的「能力速览」网格：无边框、浅灰卡片、悬停抬起。
 */
export function FlashRecords({ site }: FlashRecordsProps) {
  return (
    <section id="records" className="sec sec-soft">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow"><i>08</i>刷机记录</span>
            <h2 className="h-section">每次刷机，都有回溯</h2>
            <p className="lede">
              1.0.0 Rust 客户端在每次刷机或擦除后，会自动把「动作、设备、结果、耗时」上传到云端。
              你可以在控制台的「刷机记录」页按时间回溯自己的操作历史。
            </p>
          </div>
        </Reveal>

        <Reveal delay={0.08}>
          <div className="caps-grid">
            {FLASH_FEATURES.map((f) => (
              <article className="cap" key={f.title}>
                <div className="cap-top">
                  <span className="cap-proto">{f.tag}</span>
                </div>
                <h3>{f.title}</h3>
                <p>{f.desc}</p>
              </article>
            ))}
          </div>
        </Reveal>

        <Reveal delay={0.14}>
          <div className="rust-note glass">
            <div className="rust-note-head">
              <span className="rust-badge">Rust 客户端限定</span>
              <p>
                刷机记录的上报链路从 <strong>1.0.0 起内置在 Rust 版客户端</strong>中。
                旧版 C++（4.x）客户端没有上报点，服务端也会拒收非 Rust 来源的上报 ——
                这样表里的每一条都来自行为一致、可信的那条链路。
              </p>
            </div>
            <a href="/console/" className="link-more">前往控制台查看我的记录</a>
          </div>
        </Reveal>
      </div>
    </section>
  );
}
