"use client";

import { useEffect } from "react";

/**
 * 磨砂玻璃卡片的指针驱动层（光斑 + 边缘提亮 + 3D 倾斜）。
 *
 * ## 交互契约（样式在 public/css/frost.css 的「磨砂玻璃卡片」段）
 *
 * · 指针在卡片内移动时，把四个 CSS 变量写到卡片上：
 *     --mx / --my  光标在卡片内的坐标（驱动光斑与边缘提亮的位置）
 *     --rx / --ry  倾斜角（≤4°，随光标位置变化）
 *     --spot       光斑可见度（1 = 悬停中）
 *   并加 `.is-tilting` 类（该类下 transform 不做过渡 —— 跟手）；
 *   同时写 inline transform：`perspective(1100px) translateY(-3px) rotateX() rotateY()`。
 * · 移出卡片：移除 is-tilting 与 inline transform，--spot 归 0 ——
 *   transform 回到无 inline 状态，走 frost.css 里 .55s 的过渡平滑复原。
 *
 * ## 为什么用事件委托而不是给每张卡片挂监听
 *
 * 卡片是 React 渲染的（部分在 Reveal 包装里），逐个挂 ref 会把展示组件和
 * 交互层耦死；委托只需要一个组件挂在 layout，新增卡片自动生效。
 *
 * ## 边界
 *
 * · 只在「支持悬停的精确指针」（`(hover: hover) and (pointer: fine)`）下启用 ——
 *   触屏没有 hover，tilt 没有意义；
 * · `prefers-reduced-motion: reduce` 下完全不启用；
 * · 滚动时光标不动但卡片动了，光斑会错位 —— 监听 scroll 用最后一次指针
 *   坐标重算（rAF 节流）；
 * · 事件目标是 document，`closest` 找 `.glass` —— SVG 元素同样支持 closest。
 */

const SELECTOR = ".glass";
const MAX_TILT_DEG = 4;

export function GlassCards() {
  useEffect(() => {
    const hoverable =
      typeof window.matchMedia === "function" &&
      window.matchMedia("(hover: hover) and (pointer: fine)").matches;
    const reduced =
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (!hoverable || reduced) return;

    let raf = 0;
    // 最后一次指针事件相对卡片左上角的坐标（滚动重算时复用）。
    let localX = 0;
    let localY = 0;
    let card: HTMLElement | null = null;

    const apply = () => {
      raf = 0;
      if (!card) return;
      const rect = card.getBoundingClientRect();
      if (rect.width < 4 || rect.height < 4) return;
      // 归一化到 0..1，再映射到 ±MAX_TILT_DEG。光标越靠边倾斜越大，
      // 中心点保持水平 —— 与 apple.com 产品卡的 tilt 同一套手感。
      const nx = Math.min(Math.max(localX / rect.width, 0), 1);
      const ny = Math.min(Math.max(localY / rect.height, 0), 1);
      const rx = (0.5 - ny) * 2 * MAX_TILT_DEG;
      const ry = (nx - 0.5) * 2 * MAX_TILT_DEG;
      card.style.setProperty("--mx", `${localX.toFixed(1)}px`);
      card.style.setProperty("--my", `${localY.toFixed(1)}px`);
      card.style.setProperty("--rx", `${rx.toFixed(2)}deg`);
      card.style.setProperty("--ry", `${ry.toFixed(2)}deg`);
      card.style.setProperty("--spot", "1");
      card.style.transform =
        `perspective(1100px) translateY(-3px) ` +
        `rotateX(${rx.toFixed(2)}deg) rotateY(${ry.toFixed(2)}deg)`;
    };

    const schedule = () => {
      if (!raf) raf = requestAnimationFrame(apply);
    };

    const reset = (el: HTMLElement) => {
      el.classList.remove("is-tilting");
      el.style.removeProperty("transform");
      el.style.setProperty("--spot", "0");
    };

    const onPointerMove = (e: PointerEvent) => {
      const target = e.target as Element | null;
      const el = (target?.closest?.(SELECTOR) as HTMLElement | null) ?? null;
      if (el !== card) {
        if (card) reset(card);
        card = el;
      }
      if (!card) return;
      const rect = card.getBoundingClientRect();
      localX = e.clientX - rect.left;
      localY = e.clientY - rect.top;
      if (!card.classList.contains("is-tilting")) card.classList.add("is-tilting");
      schedule();
    };

    const onLeave = () => {
      if (raf) {
        cancelAnimationFrame(raf);
        raf = 0;
      }
      if (card) {
        reset(card);
        card = null;
      }
    };

    const onScroll = () => {
      // 滚动时指针没动但卡片相对视口在动 —— 用最后一次局部坐标重算。
      if (card) schedule();
    };

    document.addEventListener("pointermove", onPointerMove, { passive: true });
    document.addEventListener("pointerleave", onLeave);
    window.addEventListener("blur", onLeave);
    window.addEventListener("scroll", onScroll, { passive: true });

    return () => {
      document.removeEventListener("pointermove", onPointerMove);
      document.removeEventListener("pointerleave", onLeave);
      window.removeEventListener("blur", onLeave);
      window.removeEventListener("scroll", onScroll);
      onLeave();
    };
  }, []);

  return null;
}
