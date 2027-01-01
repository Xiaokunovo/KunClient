"use client";

import { useEffect, useState } from "react";

/**
 * Hero 标题逐词浮现（apple.com 发布会页的标志性开场）。
 *
 * 把标题按字符切成若干词块，依次以 12ms 间隔做 8px 上浮 + 淡入。
 * 中文按字符、英文按词 —— 用 Intl.Segmenter 切，没有就整句淡入。
 *
 * 🔴 兜底：无 Segmenter / reduced-motion / JS 关闭 → 整句直接显示。
 *    SSR 直出的是完整文本，切分只在客户端做，爬虫看到的是完整标题。
 */
export function RevealTitle({
  text,
  className = "",
  staggerMs = 28,
}: {
  text: string;
  className?: string;
  /** 每个词块的间隔 ms */
  staggerMs?: number;
}) {
  const [chunks, setChunks] = useState<string[] | null>(null);

  useEffect(() => {
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    // Intl.Segmenter 切词：中文按字、英文按词
    const Seg = (Intl as unknown as { Segmenter?: new (l: string, o: { granularity: string }) => { segment: (s: string) => Iterable<{ segment: string }> } }).Segmenter;
    if (!Seg) return;
    try {
      const seg = new Seg("zh", { granularity: "grapheme" });
      const parts = [...seg.segment(text)].map((s) => s.segment);
      if (parts.length > 1 && parts.length < 60) setChunks(parts);
    } catch { /* 不支持就算了 */ }
  }, [text]);

  if (!chunks) return <span className={className}>{text}</span>;

  return (
    <span className={`rv-title ${className}`} aria-label={text}>
      {chunks.map((c, i) => (
        <span
          key={i}
          className="rv-chunk"
          aria-hidden="true"
          style={{ animationDelay: `${(i * staggerMs) / 1000}s` }}
        >
          {c === " " ? "\u00A0" : c}
        </span>
      ))}
    </span>
  );
}
