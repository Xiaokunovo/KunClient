"use client";

import { useEffect, useRef, useState } from "react";

/**
 * 数字滚动（Apple 发布会页的风格：数字短促地「跑」到目标值）。
 *
 * 与旧版的差别：
 *   · 起点不是 0 而是 target 的 55% —— 从 0 数上去又土又慢；
 *   · 时长 900ms、指数缓出，克制；
 *   · 仍然有完整的兜底链：IO 不触发 → 立即显示目标值；
 *     rAF 不可用 → 立即显示目标值；reduced-motion → 立即显示目标值。
 *   · 🔴 数字永远是正确的：哪怕动画没跑，SSR 直出的 HTML 里写的就是目标值，
 *     动画只是客户端的「补一刀」，爬虫/无头/慢网看到的就是终值。
 */
export function CountUp({
  to,
  suffix = "",
  duration = 900,
  className = "",
}: {
  to: number;
  suffix?: string;
  duration?: number;
  className?: string;
}) {
  const ref = useRef<HTMLSpanElement>(null);
  const [display, setDisplay] = useState(to); // SSR 直出终值
  const started = useRef(false);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;

    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    if (typeof IntersectionObserver === "undefined" || typeof requestAnimationFrame === "undefined") return;

    const run = () => {
      if (started.current) return;
      started.current = true;
      const from = Math.round(to * 0.55);
      const t0 = performance.now();
      const tick = (now: number) => {
        const p = Math.min(1, (now - t0) / duration);
        const eased = 1 - Math.pow(2, -10 * p);
        setDisplay(Math.round(from + (to - from) * eased));
        if (p < 1) requestAnimationFrame(tick);
        else setDisplay(to);
      };
      requestAnimationFrame(tick);
    };

    const io = new IntersectionObserver(
      ([entry]) => {
        if (entry.isIntersecting) {
          run();
          io.disconnect();
        }
      },
      { threshold: 0.4 }
    );
    io.observe(el);
    return () => io.disconnect();
  }, [to, duration]);

  return (
    <span ref={ref} className={className}>
      {display}
      {suffix}
    </span>
  );
}
