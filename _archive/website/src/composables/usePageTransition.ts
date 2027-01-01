import { onBeforeUnmount, onMounted } from 'vue';

/**
 * 多页静态站（首页 + 三个法务页）之间的离场 / 入场过渡。
 * 首页内部锚点（#features 等）与跨域 / 新标签链接不拦截。
 */
export function usePageTransition() {
  const onClick = (event: MouseEvent) => {
    if (event.defaultPrevented || event.button !== 0) return;
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;

    const target = event.target as Element | null;
    const anchor = target?.closest?.('a') as HTMLAnchorElement | null;
    if (!anchor) return;
    if (anchor.target && anchor.target !== '_self') return;
    if (anchor.hasAttribute('download')) return;

    const href = anchor.getAttribute('href');
    if (!href || href.startsWith('#') || href.startsWith('mailto:') || href.startsWith('tel:')) return;

    let url: URL;
    try {
      url = new URL(anchor.href, window.location.href);
    } catch {
      return;
    }
    if (url.origin !== window.location.origin) return;
    // 同页（仅 hash 不同，或路径完全相同且没有查询参数变化）交给浏览器默认行为
    if (url.pathname === window.location.pathname && url.search === window.location.search) return;
    // 控制台 / 管理后台是独立应用，不做离场延迟
    if (url.pathname.startsWith('/console') || url.pathname.startsWith('/admin')) return;

    event.preventDefault();
    document.documentElement.classList.add('is-leaving');
    const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
    window.setTimeout(() => {
      window.location.href = url.href;
    }, reduce ? 0 : 200);
  };

  onMounted(() => {
    document.documentElement.classList.remove('is-leaving');
    document.addEventListener('click', onClick);
  });

  onBeforeUnmount(() => {
    document.removeEventListener('click', onClick);
  });
}
