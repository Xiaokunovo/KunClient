/// <reference types="vite/client" />

declare module '*.vue' {
  import type { DefineComponent } from 'vue';
  const component: DefineComponent<Record<string, unknown>, Record<string, unknown>, unknown>;
  export default component;
}

interface ImportMetaEnv {
  readonly VITE_API_BASE?: string;
  readonly VITE_CONSOLE_URL?: string;
  readonly VITE_ADMIN_URL?: string;
  readonly VITE_ADMIN_EMAIL?: string;
  // 兼容旧 Next 构建时注入的变量名
  readonly NEXT_PUBLIC_API_BASE?: string;
  readonly NEXT_PUBLIC_CONSOLE_URL?: string;
  readonly NEXT_PUBLIC_ADMIN_URL?: string;
  readonly NEXT_PUBLIC_ADMIN_EMAIL?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
