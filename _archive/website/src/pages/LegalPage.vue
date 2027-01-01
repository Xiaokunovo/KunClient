<script setup lang="ts">
import { computed } from 'vue';
import { ADMIN_EMAIL } from '@/lib/data';
import { usePageTransition } from '@/composables/usePageTransition';
import { useTheme } from '@/composables/useTheme';
import privacyHtml from '@/components/legal/privacy.html?raw';
import termsHtml from '@/components/legal/terms.html?raw';
import disclaimerHtml from '@/components/legal/disclaimer.html?raw';
import BrandMark from '@/components/BrandMark.vue';
import ThemeToggle from '@/components/ThemeToggle.vue';
import ScrollProgress from '@/components/ScrollProgress.vue';
import ToTop from '@/components/ToTop.vue';
import SplitText from '@/components/vuebits/SplitText.vue';
import AnimatedContent from '@/components/vuebits/AnimatedContent.vue';
import ClickSpark from '@/components/vuebits/ClickSpark.vue';

type LegalKey = 'privacy' | 'terms' | 'disclaimer';

const props = defineProps<{ page: LegalKey }>();

const LEGAL_LINKS: { key: LegalKey; href: string; label: string }[] = [
  { key: 'privacy', href: '/privacy/', label: '隐私政策' },
  { key: 'terms', href: '/terms/', label: '用户协议' },
  { key: 'disclaimer', href: '/disclaimer/', label: '免责声明' },
];

const PAGES: Record<LegalKey, { title: string; updated: string; html: string }> = {
  privacy: { title: '隐私政策', updated: '2026-12-26', html: privacyHtml },
  terms: { title: '用户协议', updated: '2026-12-26', html: termsHtml },
  disclaimer: { title: '免责声明', updated: '2026-12-26', html: disclaimerHtml },
};

const meta = computed(() => PAGES[props.page] ?? PAGES.privacy);
const { theme } = useTheme();
const sparkColors = computed(() =>
  theme.value === 'light' ? ['#d94822', '#a85f18', '#0b7a66'] : ['#ff7a45', '#f4b45f', '#5fe3c0'],
);

usePageTransition();
</script>

<template>
  <ClickSpark
    class-name="spark-root"
    :spark-color="sparkColors"
    :spark-count="9"
    :spark-size="11"
    :spark-radius="26"
    :spark-width="1.6"
    :duration="460"
    shape="line"
    :glow="5"
    :randomness="0.35"
  >
    <ScrollProgress />

    <header class="legal-top">
      <div class="wrap legal-top-inner">
        <BrandMark />
        <nav class="legal-top-links" aria-label="法律条款导航">
          <a
            v-for="l in LEGAL_LINKS"
            :key="l.key"
            :href="l.href"
            :class="{ active: l.key === page }"
            :aria-current="l.key === page ? 'page' : undefined"
          >
            {{ l.label }}
          </a>
          <ThemeToggle />
          <a href="/" class="legal-back">
            <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M19 12H5M11 6l-6 6 6 6" />
            </svg>
            返回首页
          </a>
        </nav>
      </div>
    </header>

    <main class="legal-main">
      <div class="legal-bg" aria-hidden="true">
        <div class="legal-orb legal-orb--1" />
        <div class="legal-orb legal-orb--2" />
        <div class="legal-grid-bg" />
      </div>

      <div class="wrap legal-wrap">
        <div class="legal-head">
          <span class="eyebrow">
            <i>LEGAL</i>
            <span>法律条款</span>
            <b aria-hidden="true" />
          </span>
          <SplitText
            :text="meta.title"
            tag="h1"
            class-name="h-section legal-title"
            split-type="chars"
            effect="rise"
            trigger="load"
            text-align="left"
            :delay="70"
            :duration="1"
            :mask="true"
            :threshold="0"
          />
          <p class="legal-updated">
            最后更新：{{ meta.updated }}
            <i aria-hidden="true" />
            生效日期：{{ meta.updated }}
          </p>
        </div>

        <AnimatedContent :delay="0.08" :distance="36" :duration="0.9" :blur="4" :threshold="0.01" trigger="mount">
          <article class="legal-body" v-html="meta.html" />
        </AnimatedContent>

        <div class="legal-foot">
          <p>
            运营主体：个人开发者「小坤ovo」　·　联系方式：
            <a :href="`mailto:${ADMIN_EMAIL}`">{{ ADMIN_EMAIL }}</a>
          </p>
          <p>
            <template v-for="(l, i) in LEGAL_LINKS" :key="l.key">
              <span v-if="i > 0">　·　</span>
              <a :href="l.href">{{ l.label }}</a>
            </template>
            　·　<a href="/">返回首页</a>
          </p>
          <p class="legal-copy">© {{ new Date().getFullYear() }} KunClient · 2027 新岁启封</p>
        </div>
      </div>
    </main>

    <ToTop />
  </ClickSpark>
</template>
