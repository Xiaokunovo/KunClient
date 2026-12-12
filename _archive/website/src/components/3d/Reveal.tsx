"use client";

import { useEffect, useRef, type CSSProperties, type ReactNode } from "react";

/**
 * 入场原语（Apple 风格）。
 *
 * 动效语言：20px 位移 + 淡入 + 极轻微上浮，错峰靠 --d 变量。
 * 与上一版的差别只有**缓动曲线**：cubic-bezier(0.16,1,0.3,1)（Apple 常用的
 * 快出慢收），观感是「干脆地出现」而不是「慢慢飘上来」。
 *
 * 兜底三连（上一版踩过的坑，全部保留）：
 *   ① IntersectionObserver + rAF 节流 scroll 兜底（高速滚动时 IO 可能整段跳过）
 *   ② 1.2s failSafe 强制显示 —— 内容不可见比动效丢帧严重得多
 *   ③ 初始隐藏态写在 `.js .rv` 下：脚本被禁用时内容默认可见
 * 🔴 reduced-motion 用户直接显示，不做任何动画。
 */
export function Reveal({
  children,
  delay = 0,
  className = "",
  /** 进场方向：up（默认）/ fade / left / right / scale */
  variant = "up",
  /** 位移距离 px，默认 20 */
  distance = 20,
}: {
  children: ReactNode;
  /** 秒，块内错峰 */
  delay?: number;
  className?: string;
  variant?: "up" | "fade" | "left" | "right" | "scale";
  distance?: number;
}) {
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;

    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) {
      el.classList.add("in");
      return;
    }
    if (typeof IntersectionObserver === "undefined") {
      el.classList.add("in");
      return;
    }

    let raf = 0;
    const reveal = () => {
      el.classList.add("in");
      io.disconnect();
      window.removeEventListener("scroll", onScroll);
      if (raf) cancelAnimationFrame(raf);
    };

    const check = () => {
      raf = 0;
      const r = el.getBoundingClientRect();
      if (r.bottom <= 0 || r.top < window.innerHeight * 0.92) reveal();
    };
    const onScroll = () => {
      if (!raf) raf = requestAnimationFrame(check);
    };

    const io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) {
          if (e.isIntersecting) reveal();
        }
      },
      { threshold: 0.08, rootMargin: "0px 0px -8% 0px" }
    );
    io.observe(el);
    window.addEventListener("scroll", onScroll, { passive: true });

    const failSafe = window.setTimeout(reveal, 1200);

    return () => {
      window.clearTimeout(failSafe);
      io.disconnect();
      window.removeEventListener("scroll", onScroll);
      if (raf) cancelAnimationFrame(raf);
    };
  }, []);

  return (
    <div
      ref={ref}
      className={`rv rv-${variant}${className ? " " + className : ""}`}
      style={{ "--d": `${delay}s`, "--rv-d": `${distance}px` } as CSSProperties}
    >
      {children}
    </div>
  );
}
