"use client";

import { useEffect, useState } from "react";
import { NAV_LINKS, CONSOLE_URL } from "@/lib/data";
import { useActiveSection } from "@/hooks/useActiveSection";
import { BrandMark } from "./BrandMark";

interface NavProps {
  /** 官网下载关闭时传空串：版本号一起收起（与控制台「官网展示」开关同口径）。 */
  version?: string;
}

/**
 * 顶部导航（2027 新岁雅致风）。
 *
 *   · 60px 暖纸磨砂吸顶栏，顶部一条朱红—古金细线；
 *   · 品牌改为「坤」字朱红印章 + 宋体字标 + 新岁小签，保留 <em>Client</em> 结构；
 *   · 链接 13px、活动项朱红浅底；右侧版本胶囊与朱红控制台按钮。
 */
export function Nav({ version = "" }: NavProps) {
  const [menu, setMenu] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  const ids = useActiveSection(NAV_LINKS.map((l) => l.href.replace("#", "")));
  const active = ids;

  useEffect(() => {
    const onScroll = () => setScrolled(window.scrollY > 40);
    onScroll();
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => window.removeEventListener("scroll", onScroll);
  }, []);

  useEffect(() => {
    // 移动菜单展开时锁滚动
    document.body.style.overflow = menu ? "hidden" : "";
    return () => { document.body.style.overflow = ""; };
  }, [menu]);

  return (
    <>
      <nav className={`nav${scrolled ? " scrolled" : ""}`}>
        <div className="nav-inner">
          <a href="/" className="brand" aria-label="KunClient 首页">
            <BrandMark />
            <span className="brand-text">Kun<em>Client</em></span>
            <span className="brand-fest">新岁</span>
          </a>

          <div className="nav-links">
            {NAV_LINKS.map((l) => (
              <a
                key={l.href}
                href={l.href}
                className={active === l.href.replace("#", "") ? "active" : ""}
              >
                {l.label}
              </a>
            ))}
          </div>

          <div className="nav-right">
            {version ? <span className="nav-ver">v{version}</span> : null}
            <a href={CONSOLE_URL} className="btn sm">控制台</a>
            <button
              type="button"
              className="nav-toggle"
              aria-label="菜单"
              aria-expanded={menu}
              onClick={() => setMenu((v) => !v)}
            >
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round">
                {menu ? <path d="M6 6l12 12M6 18L18 6" /> : <path d="M4 8h16M4 16h16" />}
              </svg>
            </button>
          </div>
        </div>
      </nav>

      <div className={`mobile-menu${menu ? " open" : ""}`}>
        <div>
          <div className="wrap">
            {NAV_LINKS.map((l) => (
              <a key={l.href} href={l.href} onClick={() => setMenu(false)}>{l.label}</a>
            ))}
            <a href={CONSOLE_URL} className="mm-cta" onClick={() => setMenu(false)}>进入控制台</a>
          </div>
        </div>
      </div>
    </>
  );
}
