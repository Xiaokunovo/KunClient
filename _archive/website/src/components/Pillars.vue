<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { API_BASE, FEATURE_HINTS, MODULES } from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import SectionHead from './SectionHead.vue';
import SpotlightCard from './vuebits/SpotlightCard.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const { theme } = useTheme();

interface PillarData {
  no: string;
  title: string;
  desc: string;
  items: string[];
}

interface LiveModule {
  id: string;
  name: string;
  title: string;
  desc?: string;
  features?: string[];
}

interface LiveLimits {
  modules?: LiveModule[];
  features?: { key: string; label: string }[];
}

const MODULE_NO: Record<string, string> = { m1: '01', m2: '02', m3: '03' };

const live = ref<PillarData[] | null>(null);

onMounted(async () => {
  try {
    const res = await fetch(`${API_BASE}/api/app/limits`);
    const d = (await res.json()) as { success?: boolean; data?: LiveLimits };
    if (!d?.success || !d.data) return;
    const mods = Array.isArray(d.data.modules) ? d.data.modules : [];
    const labels = new Map<string, string>();
    (d.data.features || []).forEach((f) => labels.set(f.key, f.label || f.key));
    if (!mods.length) return;
    live.value = mods.map((m, i) => ({
      no: MODULE_NO[m.id] || String(i + 1).padStart(2, '0'),
      title: m.title || m.name,
      desc: m.desc || '',
      items: (m.features || []).map((k) => FEATURE_HINTS[k] || labels.get(k) || k),
    }));
  } catch {
    /* 接口不可达时继续使用静态兜底 */
  }
});

const shown = computed<PillarData[]>(() => {
  if (live.value) return live.value;
  return MODULES.map((m) => ({ no: m.no, title: m.title, desc: m.desc, items: m.items }));
});

const lede = computed(() => {
  const titles = shown.value.map((p) => p.title).join('、');
  return `${titles} —— 客户端功能按这三块组织，登录账号后全部功能即时开放，官网、控制台与程序里看到的分类是同一套。`;
});
</script>

<template>
  <section id="features" class="sec sec-pillars">
    <div class="wrap">
      <SectionHead index="02" kicker="能力全景" title="三块模块，覆盖全部功能" :lede="lede" />

      <div class="mods-grid">
        <AnimatedContent
          v-for="(p, i) in shown"
          :key="p.no"
          class-name="mod-cell"
          :delay="0.06 * i + 0.04"
          :distance="42"
          :duration="0.85"
          :blur="5"
          :threshold="0.05"
        >
          <SpotlightCard
            class-name="sc-card mod-card"
            :theme="theme"
            :spotlight-color="['#ff6a3d', '#f4b45f', '#62dfc2'][i % 3]"
            :intensity="0.14"
            :spotlight-size="340"
            :border-glow="0.5"
            :proximity="100"
            :grain="0.2"
          >
            <div class="mod-head">
              <div class="mod-top">
                <span class="mod-no">MODULE {{ p.no }}</span>
                <span class="mod-count">{{ p.items.length }} 项</span>
              </div>
              <h3 class="mod-title">{{ p.title }}</h3>
              <p class="mod-desc">{{ p.desc }}</p>
            </div>
            <ul class="mod-list">
              <template v-if="p.items.length === 0">
                <li class="is-empty">暂未包含功能</li>
              </template>
              <li v-for="it in p.items" v-else :key="it">{{ it }}</li>
            </ul>
            <div class="mod-foot">
              <span>归入模块 {{ p.no }}</span>
              <i aria-hidden="true" />
            </div>
          </SpotlightCard>
        </AnimatedContent>
      </div>
    </div>
  </section>
</template>
