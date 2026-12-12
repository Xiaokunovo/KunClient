import { Reveal } from "./3d/Reveal";
import { SITE_STATS, type SiteInfo } from "@/lib/data";

/* ───────────────────────── 数据带 ───────────────────────── */

/**
 * 单个数字格。
 *
 * 🔴 2026-12-11 改动：**去掉数字滚动**（原来用 useCountUp 从 0 数上去）。
 *    两个原因：
 *      ① 静态导出 + 首屏外区块时，IO 不触发就会永远停在 0 —— 截图/爬虫/慢网下
 *         看到的是「0 功能页面」，是实打实的错误信息；
 *      ② apple.com 的规格数字从来不做滚动动画，数字就是数字。
 *    现在数字由服务端直出目标值，只跟随整块的 Reveal 淡入。
 */
function StatCell({ to, suffix, label }: { to: number; suffix: string; label: string }) {
  return (
    <div className="stat">
      <b>
        {to}
        {suffix}
      </b>
      <i>{label}</i>
    </div>
  );
}

/**
 * 数据带（apple.com 式）。
 *
 * Apple 在深色段里放数字时：超大、等宽、白字，下面是 15px 灰字标签，
 * 三列等分、居中，没有边框也没有分隔线 —— 间距本身就是分隔。
 * 第四格仍按 2026-11-17 的决定不恢复（口径打架，见旧版注释）。
 */
export function Stats({ site }: { site: SiteInfo }) {
  const stats = [...SITE_STATS];
  return (
    <section className="sec-tight sec-dark" style={{ paddingTop: 88, paddingBottom: 88 }}>
      <div className="wrap">
        <Reveal>
          <div className="stats stats-3">
            {stats.map((s) => (
              <StatCell key={s.label} to={s.to} suffix={s.suffix} label={s.label} />
            ))}
          </div>
        </Reveal>
      </div>
    </section>
  );
}

/* ───────────────────── 使用流程 ───────────────────── */

const FLOW = [
  { n: "01", title: "连接设备", desc: "自动检测 ADB / Fastboot / EDL 9008 与联发科 BROM 设备，认出芯片型号，驱动异常时给出明确指引。" },
  { n: "02", title: "读取分区表", desc: "逐 LUN 解析 GPT，分区按组呈现，可搜索、可勾选 —— 只动你选中的那几个。" },
  { n: "03", title: "解析固件", desc: "rawprogram / patch XML 与 MTK scatter 全量解析，分段镜像按原始扇区完整刷入。" },
  { n: "04", title: "刷写与复位", desc: "实时进度与速率反馈，完成后自动重启；全程日志可保存回溯。" },
];

/**
 * 使用流程（apple.com 式）。
 *
 * Apple 讲流程时用「四列 + 顶部一条发丝线 + 每列之间竖线」的极简表格，
 * 编号是小号蓝色字而不是圆圈图形。这里保持同一套：编号 13px、蓝色、字重 600。
 */
export function Flow() {
  return (
    <section id="flow" className="sec">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow"><i>03</i>使用流程</span>
            <h2 className="h-section">四步走完一次刷机</h2>
            <p className="lede">
              每一步都可以停下来看日志、看进度，出了问题能回到上一步；
              不需要刷机时，工具组的七个页面可以单独使用。
            </p>
          </div>
        </Reveal>

        <Reveal delay={0.05}>
          <div className="flow">
            {FLOW.map((s) => (
              <div className="flow-item" key={s.n}>
                <span className="flow-node">{s.n}</span>
                <h3>{s.title}</h3>
                <p>{s.desc}</p>
              </div>
            ))}
          </div>
        </Reveal>
      </div>
    </section>
  );
}

/* ───────────────────────── 关于 / 团队 ───────────────────────── */

/** 角色图标：细线、圆角端点，Apple SF Symbols 的描边规格（1.5px stroke）。 */
function RoleIcon({ kind }: { kind: string }) {
  const common = {
    width: 22,
    height: 22,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: 1.5,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
  };
  if (kind === "dev") {
    return (
      <svg {...common} aria-hidden="true">
        <path d="M8.5 8.5 5 12l3.5 3.5" />
        <path d="M15.5 8.5 19 12l-3.5 3.5" />
        <path d="M13.4 6.5 10.6 17.5" />
      </svg>
    );
  }
  if (kind === "server") {
    return (
      <svg {...common} aria-hidden="true">
        <rect x="3.5" y="4.5" width="17" height="6" rx="1.6" />
        <rect x="3.5" y="13.5" width="17" height="6" rx="1.6" />
        <path d="M7 7.5h.01M7 16.5h.01" />
      </svg>
    );
  }
  return (
    <svg {...common} aria-hidden="true">
      <rect x="3.5" y="4.5" width="17" height="15" rx="1.6" />
      <path d="M3.5 9h17" />
      <path d="M9.5 9v10.5" />
    </svg>
  );
}

/**
 * 关于（apple.com 式）。
 *
 * Apple 的「团队 / 支持」区块永远是三张浅灰卡 + 一组胶囊标签，
 * 人名用 21px 半粗体，QQ 号用等宽小字。没有边框、没有阴影。
 */
export function Team() {
  const team = [
    { icon: "dev", title: "开发者", name: "小坤ovo", sub: "QQ: 2089449185" },
    { icon: "server", title: "服务器支持", name: "香菜", sub: "QQ: 3328761646" },
    { icon: "design", title: "UI 设计", name: "魚", sub: "QQ: 1708315952" },
  ];
  const thanks = [
    { name: "张天师", qq: "3098258542" },
    { name: "Ramdisk", qq: "2669016593" },
    { name: "小楠xiaonan", qq: "487825006" },
    { name: "清辞", qq: "3756541352" },
    { name: "皓皓的小月", qq: "1541420886" },
    { name: "木尘", qq: "1742192857" },
  ];
  const reporters = [
    { name: "河南省省长-青墨", qq: "2117598242" },
    { name: "♂甩@棍🇨🇳", qq: "2433862624" },
    { name: "是宝不是贝^", qq: "1781653834" },
  ];

  return (
    <section id="about" className="sec sec-soft">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow"><i>08</i>关于</span>
            <h2 className="h-section">由爱好者维护的工具</h2>
            <p className="lede">
              KunClient 由刷机爱好者一起开发维护，服务器、界面与测试都由社区成员志愿投入。
            </p>
          </div>
        </Reveal>

        <div className="team">
          {team.map((t, i) => (
            <Reveal key={t.title} delay={0.06 * i}>
              <div className="team-card">
                <span className="team-ico"><RoleIcon kind={t.icon} /></span>
                <h3>{t.title}</h3>
                <p>{t.name}</p>
                <small>{t.sub}</small>
              </div>
            </Reveal>
          ))}
        </div>

        <Reveal delay={0.1}>
          <div className="thanks">
            <div className="thanks-title">鸣谢</div>
            <div className="thanks-list">
              {thanks.map((t) => (
                <div className="thanks-item" key={t.name}>
                  <b>{t.name}</b>
                  <span>QQ: {t.qq}</span>
                </div>
              ))}
            </div>
          </div>
        </Reveal>

        <Reveal delay={0.14}>
          <div className="thanks">
            <div className="thanks-title">
              反馈人员
              <i className="thanks-note">提交缺陷与体验问题</i>
            </div>
            <div className="thanks-list">
              {reporters.map((t) => (
                <div className="thanks-item" key={t.name}>
                  <b>{t.name}</b>
                  <span>QQ: {t.qq}</span>
                </div>
              ))}
            </div>
          </div>
        </Reveal>
      </div>
    </section>
  );
}
