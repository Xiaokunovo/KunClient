import { ADMIN_EMAIL } from "@/lib/data";
import { BrandMark } from "./BrandMark";

/**
 * 法务页（隐私政策 / 用户协议 / 免责声明）的公共外壳（2027 新岁雅致风）。
 *
 * 暖纸阅读器：顶栏是 sticky 的品牌条 + 三份条款互链（路径与 LEGAL_LINKS 一律不动）；
 * 正文是宣纸白卡片，标题用宋体、朱红侧标；链接与返回入口与旧版一致。
 */
export const LEGAL_LINKS = [
  { href: "/privacy", label: "隐私政策" },
  { href: "/terms", label: "用户协议" },
  { href: "/disclaimer", label: "免责声明" },
];

export function LegalShell({
  title,
  updated,
  children,
}: {
  title: string;
  updated: string;
  children: React.ReactNode;
}) {
  return (
    <>
      <header className="legal-top">
        <div className="wrap legal-top-inner">
          <a href="/" className="brand">
            <BrandMark />
            <span className="brand-text">Kun<em>Client</em></span>
          </a>
          <nav className="legal-top-links">
            {LEGAL_LINKS.map((l) => (
              <a key={l.href} href={l.href}>{l.label}</a>
            ))}
            <a href="/">返回首页</a>
          </nav>
        </div>
      </header>

      <main className="legal-main">
        <div className="wrap">
          <div className="legal-head">
            <span className="eyebrow">法律条款</span>
            <h1 className="h-section">{title}</h1>
            <p className="lede">最后更新：{updated}　·　生效日期：{updated}</p>
          </div>

          <article className="legal-body">{children}</article>

          <div className="legal-foot">
            <p>
              运营主体：个人开发者「小坤ovo」　·　联系方式：
              <a href={`mailto:${ADMIN_EMAIL}`}>{ADMIN_EMAIL}</a>
            </p>
            <p>
              {LEGAL_LINKS.map((l, i) => (
                <span key={l.href}>
                  {i > 0 ? "　·　" : ""}
                  <a href={l.href}>{l.label}</a>
                </span>
              ))}
              {"　·　"}
              <a href="/">返回首页</a>
            </p>
          </div>
        </div>
      </main>
    </>
  );
}
