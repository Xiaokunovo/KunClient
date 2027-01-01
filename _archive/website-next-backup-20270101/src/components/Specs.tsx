import { Reveal } from "./3d/Reveal";
import { SPECS, stageCopy, type SiteInfo, type VersionInfo } from "@/lib/data";

interface SpecsProps {
  info: VersionInfo;
  site: SiteInfo;
}

/**
 * 技术规格（apple.com 式）。
 *
 * Apple 的 "Tech Specs" 就是一张两列定义列表：左列浅灰标签、右列深色值，
 * 行之间一条 1px 发丝线，没有卡片、没有图标。
 * 「使用许可」跟免费/收费口径走；「当前版本」跟官网下载开关走。
 */
export function Specs({ info, site }: SpecsProps) {
  const open = site.downloadEnabled !== false;
  const rows = [
    ...SPECS.filter((s) => open || !s.isVersion),
    { label: "使用许可", value: stageCopy(site).license, isVersion: false },
  ];

  return (
    <section id="specs" className="sec">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow"><i>07</i>技术规格</span>
            <h2 className="h-section">运行环境</h2>
          </div>
        </Reveal>

        <Reveal delay={0.06}>
          <dl className="specs">
            {rows.map((s) => (
              <div className="spec" key={s.label}>
                <dt>{s.label}</dt>
                <dd className={s.isVersion ? "mono" : ""}>
                  {s.isVersion ? `v${info.version}` : s.value}
                </dd>
              </div>
            ))}
          </dl>
        </Reveal>
      </div>
    </section>
  );
}
