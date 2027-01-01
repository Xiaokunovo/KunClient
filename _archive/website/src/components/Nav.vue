<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { CONSOLE_URL, NAV_LINKS } from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import BrandMark from './BrandMark.vue';
import ThemeToggle from './ThemeToggle.vue';
import ShinyText from './vuebits/ShinyText.vue';

const props = withDefaults(defineProps<{ version?: string }>(), { version: '' });
const { theme } = useTheme();

const menu = ref(false);
const scrolled = ref(false);
const active = ref('/');

let raf = 0;
const spyIds = NAV_LINKS.filter((l) => l.href.startsWith('#')).map((l) => l.href.slice(1));

const measure = () => {
  raf = 0;
  scrolled.value = window.scrollY > 24;
  if (window.scrollY < 280) {
    active.value = '/';
    return;
  }
  const line = window.innerHeight * 0.38;
  let current = '';
  for (const id of spyIds) {
    const el = document.getElementById(id);
    if (!el) continue;
    if (el.getBoundingClientRect().top <= line) current = `#${id}`;
  }
  active.value = current || '/';
};

const onScroll = () => {
  if (!raf) raf = requestAnimationFrame(measure);
};

watch(menu, (open) => {
  document.body.style.overflow = open ? 'hidden' : '';
});

onMounted(() => {
  measure();
  window.addEventListener('scroll', onScroll, { passive: true });
  window.addEventListener('resize', onScroll, { passive: true });
});

onBeforeUnmount(() => {
  if (raf) cancelAnimationFrame(raf);
  window.removeEventListener('scroll', onScroll);
  window.removeEventListener('resize', onScroll);
  document.body.style.overflow = '';
});
</script>

<template>
  <header class="nav" :class="{ 'is-scrolled': scrolled }">
    <div class="nav-inner">
      <BrandMark href="/" />

      <nav class="nav-links" aria-label="主导航">
        <a
          v-for="l in NAV_LINKS"
          :key="l.href"
          :href="l.href"
          :class="{ active: active === l.href }"
          :aria-current="active === l.href ? 'page' : undefined"
        >
          {{ l.label }}
        </a>
      </nav>

      <div class="nav-right">
        <ThemeToggle />
        <span v-if="props.version" class="nav-ver">
          <ShinyText
            :text="`v${props.version}`"
            :speed="3.5"
            :color="theme === 'light' ? '#5c4a3a' : '#c9c2b6'"
            :shine-color="theme === 'light' ? '#a85f18' : '#ffd89b'"
            :shine-width="30"
          />
        </span>
        <a :href="CONSOLE_URL" class="btn btn-sm btn-primary nav-console">
          控制台
          <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M7 17 17 7M9 7h8v8" />
          </svg>
        </a>
        <button
          type="button"
          class="nav-toggle"
          :aria-expanded="menu"
          aria-label="打开菜单"
          @click="menu = !menu"
        >
          <span class="nav-toggle__lines" :class="{ open: menu }"><i /><i /></span>
        </button>
      </div>
    </div>
  </header>

  <Transition name="menu">
    <div v-if="menu" class="mobile-menu" role="dialog" aria-modal="true" aria-label="站内导航">
      <nav class="mobile-menu__links">
        <a
          v-for="(l, i) in NAV_LINKS"
          :key="l.href"
          :href="l.href"
          :style="{ '--i': i }"
          :class="{ active: active === l.href }"
          @click="menu = false"
        >
          <span class="mobile-menu__no">{{ String(i + 1).padStart(2, '0') }}</span>
          {{ l.label }}
        </a>
      </nav>
      <div class="mobile-menu__foot">
        <a :href="CONSOLE_URL" class="btn btn-primary btn-block" @click="menu = false">
          进入控制台
          <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M5 12h14M13 6l6 6-6 6" />
          </svg>
        </a>
        <p>2027 · 新岁启封 · 万事顺遂</p>
      </div>
    </div>
  </Transition>
</template>
