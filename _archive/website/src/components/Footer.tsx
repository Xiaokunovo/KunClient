import { LEGAL_LINKS } from "./LegalShell";
import { NAV_LINKS, CONSOLE_URL, ADMIN_URL, ADMIN_EMAIL, type VersionInfo, type SiteInfo } from "@/lib/data";

interface FooterProps {
  info: VersionInfo;
  site: SiteInfo;
}

/**
 * 页脚（apple.com 式）。
 *
 * Apple 的页脚是「浅灰底 + 一组 12px 灰字链接 + 一条发丝线 + 法务声明」：
 * 不用大字水印、不用深色反色、不加图标。
 * 顺序：品牌 + 站点链接 → 法务链接 → 版权与免责。
 */
export function Footer({ info, site }: FooterProps) {
  const year = new Date().getFullYear();
  const open = site.downloadEnabled !== false;

  return (
    <footer className="footer">
      <div className="wrap">
        <div className="footer-top">
          <a href="/" className="brand" aria-label="KunClient 首页">
            <img className="brand-mark" src="/logo.png" alt="" width={22} height={22} />
            <span className="brand-text">Kun<em>Client</em></span>
          </a>

          <nav className="footer-links">
            {NAV_LINKS.map((l) => (
              <a key={l.href} href={l.href}>{l.label}</a>
            ))}
            <a href={CONSOLE_URL}>控制台</a>
            <a href={ADMIN_URL}>管理后台</a>
            <a href={`mailto:${ADMIN_EMAIL}`}>邮箱联系</a>
          </nav>
        </div>

        <div className="footer-top footer-legal-row">
          <span className="footer-legal-title">法律与合规</span>
          <nav className="footer-links">
            {LEGAL_LINKS.map((l) => (
              <a key={l.href} href={l.href}>{l.label}</a>
            ))}
          </nav>
        </div>

        <div className="footer-bottom">
          <p className="footer-note">
            本工具为免费版，登录账号后即可使用全部功能，仅限对本人合法拥有、或已获得所有者明确授权的设备使用，
            严禁用于来历不明、遗失或被盗的设备，严禁用于绕开设备的防盗与账号保护机制。刷机存在风险，
            可能导致数据丢失或设备无法开机，请在操作前备份重要数据并自行承担相应后果。
            详见<a href="/disclaimer">《免责声明》</a>、<a href="/terms">《用户协议》</a>与
            <a href="/privacy">《隐私政策》</a>。
          </p>
          <p className="footer-copy">
            © {year} KunClient{open ? ` · v${info.version}` : ""}
          </p>
        </div>
      </div>
    </footer>
  );
}
