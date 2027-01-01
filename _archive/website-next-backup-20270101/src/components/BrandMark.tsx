/**
 * 品牌印章：新岁特别版用「坤」字朱红印章替代旧版蓝青 logo，
 * 与暖纸 / 朱红 / 古金的新岁雅致视觉统一。
 */
export function BrandMark({ className = "" }: { className?: string }) {
  return (
    <span className={`brand-seal${className ? " " + className : ""}`} aria-hidden="true">
      坤
    </span>
  );
}
