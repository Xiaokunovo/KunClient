"use client";

import { useEffect, useRef } from "react";

/**
 * 视差滚动（Apple 产品页的招牌效果之一）。
 *
 * 元素以 0.12 倍的速度「逆着」滚动方向缓慢上移，产生深度感。
 * 实现：监听 scroll，rAF 节流，transform: translate3d（合成器友好，
 * 不触发 layout/paint）。元素滚出视口后自动停手。
 *
 * 🔴 reduced-motion / 无 rAF 时是纯静态，图片照常显示。
 * 🔴 只做 translateY，不做 scale/rotate —— 视差要克制，过头就是廉价感。
 */
export function Parallax({
  children,
  className = "",
  speed = 0.12,
}: {
  children: React.ReactNode;
  className?: string;
  /** 0~0.3，越大视差越明显 */
  speed?: number;
}) {
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    if (typeof requestAnimationFrame === "undefined") return;

    let raf = 0;
    let active = true;

    const update = () => {
      raf = 0;
      if (!active) return;
      const r = el.getBoundingClientRect();
      // 完全在视口外就不再更新
      if (r.bottom < -200 || r.top > window.innerHeight + 200) return;
      // 元素中心相对视口中心的偏移，映射成位移
      const vh = window.innerHeight;
      const progress = (r.top + r.height / 2 - vh / 2) / vh; // -0.5 ~ 0.5 大致范围
      const shift = -progress * speed * 200; // px
      el.style.transform = `translate3d(0, ${shift.toFixed(1)}px, 0)`;
    };
    const onScroll = () => {
      if (!raf) raf = requestAnimationFrame(update);
    };

    update();
    window.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("resize", onScroll, { passive: true });

    return () => {
      active = false;
      if (raf) cancelAnimationFrame(raf);
      window.removeEventListener("scroll", onScroll);
      window.removeEventListener("resize", onScroll);
    };
  }, [speed]);

  return (
    <div ref={ref} className={`parallax${className ? " " + className : ""}`}>
      {children}
    </div>
  );
}
