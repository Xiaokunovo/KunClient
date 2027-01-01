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
    src: "/shots/edl.png?v=1.0.0-real1",
    title: "Qualcomm · EDL 9008",
    desc: "读取分区表 → 勾选 → 写入，右侧操作日志与设备信息逐步记录；分区保护、自动重启与兼容签名按机型生效。",
    span: "a",
    alt: "KunClient 1.0.15 的 EDL 刷机界面：模式与选项、分区表区域、右侧操作日志与设备信息",
  },
  {
    key: "mtk",
    src: "/shots/mtk.png?v=1.0.0-real1",
    title: "MediaTek · BROM",
    desc: "BROM 模式下选择 MTK 刷机包 / DA / Preloader，解析 scatter 后分区表可视化勾选读取、写入与擦除。",
    span: "b",
    alt: "KunClient 1.0.15 的 MTK 模式界面：MTK 端口、刷机包与引导文件选择、分区表与操作日志",
  },
  {
    key: "tools",
    src: "/shots/tools.png?v=1.0.0-real1",
    title: "安卓工具箱",
    desc: "命令行、APK 管理、文件传输、投屏、GPT 分区、OFP / OPS 解包、Super 合并、OCDT 生成、固件校验与云端驱动，按分组直达。",
    span: "c",
    alt: "KunClient 1.0.15 的安卓工具箱页：常用通道与固件专用工具卡片",
  },
  {
    key: "settings",
    src: "/shots/settings.png?v=1.0.0-real1",
    title: "设置",
    desc: "深浅色、主题色、节日装饰、新年元素、界面字体与刷机选项集中管理，改完即生效。",
    span: "d",
    alt: "KunClient 1.0.15 的设置弹层：外观、主题色、节日装饰、新年元素与界面字体",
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
              —— 换机型不用重新学一遍。下面都是 1.0.15 正式版（2027 新岁雅致风）的实际界面。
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
                      height={800}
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
