import { Reveal } from "./3d/Reveal";
import { Parallax } from "./3d/Parallax";

/**
 * 界面一览（apple.com 式，真实截图）。
 *
 * Apple 展示软件界面时：深色底、截图放在 28px 圆角的「窗口」里，
 * 顶部一条极窄的标题栏（红黄绿三点 + 窗口名），阴影很重但不刺眼；
 * 图注在窗口下方左对齐，标题 19px 半粗、说明 14px 灰。
 *
 * 动效：每个窗口在进入视口时轻微上浮 + 缩放（0.98 → 1），
 * 鼠标悬停时窗口再抬 4px；窗口内的图片用视差跟随滚动。
 *
 * 🔴 截图由客户端自带探针生成：
 *    KunClient.exe --screenshot <png> --page <key>
 *    换版流程：重跑截图 → 覆盖 public/shots/*.png → 提交。
 *    **不要**回到手绘 mockup：截图会随客户端自动更新，mockup 不会。
 */

const SHOTS = [
  {
    key: "edl",
    src: "/shots/edl.png",
    title: "Qualcomm · EDL 9008",
    desc: "读取分区表 → 勾选 → 写入，右侧日志逐步记录；分区保护与自动重启按设置生效。",
    span: "a",
    alt: "KunClient 的 EDL 刷写页：左侧分区表、底部操作按钮、右侧操作日志与设备信息",
  },
  {
    key: "mtk",
    src: "/shots/mtk.png",
    title: "MediaTek · BROM",
    desc: "BROM 握手后走 DA 通道，scatter 解析出分区布局，下载、读回、擦除都在这页。",
    span: "b",
    alt: "KunClient 的 MTK 刷写页：scatter 分区列表面板",
  },
  {
    key: "tools",
    src: "/shots/tools.png",
    title: "安卓工具",
    desc: "OFP / OPS 解包、super 处理、sparse 转换等常用操作集中在一处。",
    span: "c",
    alt: "KunClient 的安卓工具页",
  },
  {
    key: "settings",
    src: "/shots/settings.png",
    title: "设置",
    desc: "主题、字体、诊断与日志开关；诊断默认关闭，开启后才上报匿名环境信息。",
    span: "d",
    alt: "KunClient 的设置页",
  },
] as const;

export function Shots() {
  return (
    <section id="shots" className="sec sec-dark">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow">
              <i>04</i>界面一览
            </span>
            <h2 className="h-section">两条芯片线，同一套界面</h2>
            <p className="lede">
              高通 EDL 与联发科 MTK 是两套底层协议，但分区表、勾选方式、进度与日志的读法是一致的
              —— 换机型不用重新学一遍。下面都是当前版本的实际界面。
            </p>
          </div>
        </Reveal>

        <div className="shots">
          {SHOTS.map((s, i) => (
            <Reveal key={s.key} className={`shot-cell ${s.span}`} delay={0.04 * i} variant="scale">
              <figure style={{ margin: 0 }}>
                <div className="win glass">
                  <div className="win-bar">
                    <span className="win-dots">
                      <i />
                      <i />
                      <i />
                    </span>
                    <span className="win-title">KunClient — {s.title}</span>
                  </div>
                  <Parallax className="win-body" speed={0.06}>
                    <img
                      src={s.src}
                      alt={s.alt}
                      width={1280}
                      height={820}
                      loading="lazy"
                      decoding="async"
                    />
                  </Parallax>
                </div>
                <figcaption className="shot-note">
                  <b>{s.title}</b>
                  <span>{s.desc}</span>
                </figcaption>
              </figure>
            </Reveal>
          ))}
        </div>
      </div>
    </section>
  );
}
