<script setup lang="ts">
import { computed } from 'vue';
import { SPECS, stageCopy, type SiteInfo, type VersionInfo } from '@/lib/data';
import SectionHead from './SectionHead.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const props = defineProps<{ info: VersionInfo; site: SiteInfo }>();

const open = computed(() => props.site.downloadEnabled !== false);

const rows = computed(() => [
  ...SPECS.filter((s) => open.value || !s.isVersion),
  { label: '使用许可', value: stageCopy(props.site).license, isVersion: false },
]);
</script>

<template>
  <section id="specs" class="sec sec-specs">
    <div class="wrap">
      <SectionHead index="07" kicker="技术规格" title="运行环境" />

      <AnimatedContent :delay="0.05" :distance="34" :duration="0.8" :blur="4" :threshold="0.05">
        <dl class="specs-card">
          <div v-for="s in rows" :key="s.label" class="spec-row">
            <dt>{{ s.label }}</dt>
            <dd :class="{ 'is-mono': s.isVersion }">
              {{ s.isVersion ? `v${info.version}` : s.value }}
            </dd>
          </div>
        </dl>
      </AnimatedContent>
    </div>
  </section>
</template>
