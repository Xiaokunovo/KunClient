"use client";

import { useEffect, useState } from "react";
import { NAV_LINKS, CONSOLE_URL } from "@/lib/data";
import { useActiveSection } from "@/hooks/useActiveSection";

interface NavProps {
  /** 官网下载关闭时传空串：版本号一起收起（与控制台「官网展示」开关同口径）。 */
  version?: string;
}

/**
 * 顶部导航（apple.com 式）。
 *
 * 与旧版的差别：
 *   · 高度 48px（Apple 的全局导航就是 48），字号 12px，链接之间 30px；
 *   · 首屏是深色，所以导航默认**黑底半透明 + 磨砂**，文字反白；
 *   · 滚过首屏后转成浅色磨砂（.scrolled），文字转墨色 —— 这是 apple.com
 *     在深色 hero + 浅色正文页面上的标准做法，不需要换主题变量；
 *   · 右侧只留版本号与控制台入口，不做「按钮」形状（Apple 导航里没有实心按钮）。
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
    // 移动菜单展开时锁滚动，行为对齐 Apple 的全局菜单
    document.body.style.overflow = menu ? "hidden" : "";
    return () => { document.body.style.overflow = ""; };
  }, [menu]);

  return (
    <>
      <nav className={`nav${scrolled ? " scrolled" : ""}`}>
        <div className="nav-inner">
          <a href="/" className="brand" aria-label="KunClient 首页">
            <img className="brand-mark" src="/logo.png" alt="" width={22} height={22} />
            <span className="brand-text">Kun<em>Client</em></span>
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
