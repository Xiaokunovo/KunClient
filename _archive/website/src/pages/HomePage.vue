<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import {
  API_BASE,
  FALLBACK_SITE,
  FALLBACK_VERSION,
  QQ_GROUP_URL,
  type SiteInfo,
  type VersionInfo,
} from '@/lib/data';
import { usePageTransition } from '@/composables/usePageTransition';
import { useTheme } from '@/composables/useTheme';
import Nav from '@/components/Nav.vue';
import Hero from '@/components/Hero.vue';
import Capabilities from '@/components/Capabilities.vue';
import Pillars from '@/components/Pillars.vue';
import Stats from '@/components/Stats.vue';
import Flow from '@/components/Flow.vue';
import Shots from '@/components/Shots.vue';
import Download from '@/components/Download.vue';
import Plans from '@/components/Plans.vue';
import Specs from '@/components/Specs.vue';
import FlashRecords from '@/components/FlashRecords.vue';
import FAQ from '@/components/FAQ.vue';
import Team from '@/components/Team.vue';
import Footer from '@/components/Footer.vue';
import ScrollProgress from '@/components/ScrollProgress.vue';
import ToTop from '@/components/ToTop.vue';
import ClickSpark from '@/components/vuebits/ClickSpark.vue';

const info = ref<VersionInfo>({ ...FALLBACK_VERSION });
const site = ref<SiteInfo>({ ...FALLBACK_SITE });
const { theme } = useTheme();
const sparkColors = computed(() =>
  theme.value === 'light' ? ['#d94822', '#a85f18', '#0b7a66'] : ['#ff7a45', '#f4b45f', '#5fe3c0'],
);

usePageTransition();

onMounted(async () => {
  try {
    const r = await fetch(`${API_BASE}/api/app/version`);
    const d = await r.json();
    if (d?.success && d.data) {
      info.value = {
        version: d.data.version || FALLBACK_VERSION.version,
        buildDate: d.data.buildDate || '',
        changelog: d.data.changelog || '',
        // 落点由站点常量决定，不吃服务器返回值
        downloadUrl: QQ_GROUP_URL,
        forceUpdate: !!d.data.forceUpdate,
      };
    }
  } catch {
    /* 使用兜底版本信息 */
  }

  try {
    const r = await fetch(`${API_BASE}/api/site/info`);
    const d = await r.json();
    if (d?.success && d.data) {
      const s = d.data;
      site.value = {
        stage: s.stage === 'free' ? 'free' : 'beta',
        freeNow: s.freeNow !== false,
        paidMode: !!s.paidMode,
        vipRequired: !!s.vipRequired,
        trialDays: Number(s.trialDays) || 0,
        priceNote: s.priceNote || '',
        version: s.version || FALLBACK_SITE.version,
        downloadEnabled: s.downloadEnabled !== false,
      };
    }
  } catch {
    /* 使用兜底运营口径 */
  }
});
</script>

<template>
  <ClickSpark
    class-name="spark-root"
    :spark-color="sparkColors"
    :spark-count="10"
    :spark-size="12"
    :spark-radius="28"
    :spark-width="1.6"
    :duration="480"
    shape="line"
    :glow="5"
    :randomness="0.4"
  >
    <ScrollProgress />
    <Nav :version="site.downloadEnabled !== false ? info.version : ''" />

    <main>
      <Hero :info="info" :site="site" />
      <Capabilities />
      <Pillars />
      <Stats />
      <Flow />
      <Shots />
      <Download :info="info" :site="site" />
      <Plans />
      <Specs :info="info" :site="site" />
      <FlashRecords />
      <FAQ :site="site" />
      <Team />
    </main>

    <Footer :info="info" :site="site" />
    <ToTop />
  </ClickSpark>
</template>
