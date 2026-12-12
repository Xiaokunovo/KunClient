"use client";

import { useEffect, useRef, type CSSProperties, type ReactNode } from "react";

/**
 * 入场原语（方向 A 仪器稿沿用）。
 *
 * 与 v6 的差别只有一处**兜底**：除了 IntersectionObserver，还挂了一个 rAF 节流的
 * scroll 兜底 —— 用户高速滚动（或程序化 jump）时，IO 可能整段跳过某个块，
 * 那块就永远停在 `opacity:0`。兜底判断「元素顶端已经越过揭示线」就补上 `.in`，
 * 揭示后就摘监听，常驻成本为 0。
 *
 * 入场本身刻意做小：只做 16px 位移 + 淡入，不做 3D 旋转 —— 仪器稿的页面是静态的，
 * 动效只用来交代「这一块刚刚进入视野」。
 *
 * 🔴 初始隐藏态写在 `.js .rv` 下：`<html class="js">` 由 layout 的内联脚本在首帧前加上。
 *    脚本被禁用时没有这个类，内容**默认可见**，不需要 noscript 兜底。
 */
export function Reveal({
  children,
  delay = 0,
  className = "",
}: {
  children: ReactNode;
  /** 秒，块内错峰 */
  delay?: number;
  className?: string;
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

    // 兜底：元素已经越过揭示线、或已经完全滚过去（高速滚动时 IO 可能整段跳过）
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

    // 🔴 兜底中的兜底：如果因为任何原因（IO 未触发、被祖先 transform 截断、
    //    无头截图 / 打印 / 极端慢网）没能揭示，1.2s 后无条件显示。
    //    内容不可见比动效丢帧严重得多 —— 页面绝不能出现「永远空白」。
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
      className={`rv${className ? " " + className : ""}`}
      style={{ "--d": `${delay}s` } as CSSProperties}
    >
      {children}
    </div>
  );
}
