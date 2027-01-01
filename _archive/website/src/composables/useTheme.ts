import { readonly, ref } from 'vue';

export type ThemeName = 'dark' | 'light';

const STORAGE_KEY = 'kun_theme';
const THEME_COLORS: Record<ThemeName, string> = {
  // 与 index.html / 各法务页 <meta name="theme-color"> 的内联首帧脚本保持一致
  dark: '#07090c',
  light: '#f7f1e6',
};

const readFromDom = (): ThemeName => {
  if (typeof document === 'undefined') return 'light';
  return document.documentElement.dataset.theme === 'dark' ? 'dark' : 'light';
};

// 默认浅色「晨光暖纸」；初始值来自 <html data-theme>：由各页面 <head> 里的内联脚本在首帧前写好
// （localStorage 里记住的手动选择优先，其次 ?theme=light|dark，最后回落到默认浅色）
const theme = ref<ThemeName>(readFromDom());

const syncChrome = (next: ThemeName) => {
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  root.dataset.theme = next;
  root.style.colorScheme = next;
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute('content', THEME_COLORS[next]);
};

const applyTheme = (next: ThemeName, persist = true) => {
  theme.value = next;
  syncChrome(next);
  if (persist && typeof localStorage !== 'undefined') {
    try {
      localStorage.setItem(STORAGE_KEY, next);
    } catch {
      /* 隐私模式下写不了 localStorage 时只在本次会话生效 */
    }
  }
};

let booted = false;
const boot = () => {
  if (booted || typeof window === 'undefined') return;
  booted = true;
  syncChrome(theme.value);
  // 多标签页同步：另一个标签切换主题时，本页立即跟随（不重复写 localStorage）
  window.addEventListener('storage', (event) => {
    if (event.key !== STORAGE_KEY && event.key !== null) return;
    const next: ThemeName =
      event.newValue === 'light' ? 'light' : event.newValue === 'dark' ? 'dark' : readFromDom();
    applyTheme(next, false);
  });
};
boot();

export function useTheme() {
  const toggleTheme = () => applyTheme(theme.value === 'light' ? 'dark' : 'light');
  const setTheme = (next: ThemeName) => applyTheme(next === 'light' ? 'light' : 'dark');
  return { theme: readonly(theme), toggleTheme, setTheme };
}
