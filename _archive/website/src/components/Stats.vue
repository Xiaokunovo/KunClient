<script setup lang="ts">
import { computed } from 'vue';
import { SITE_STATS } from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import Beams from './vuebits/Beams.vue';
import CountUp from './vuebits/CountUp.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const { theme } = useTheme();
const isLight = computed(() => theme.value === 'light');
</script>

<template>
  <section class="stats-band" aria-label="结构性数据">
    <div class="stats-bg" aria-hidden="true">
      <Beams
        :color="isLight ? '#cf5620' : '#ff7a45'"
        :beam-width="130"
        :rotation="28"
        :speed="0.85"
        :wave-length="260"
        :depth="1"
        :sharpness="0.65"
        :twist="0.08"
        :fill-light="isLight ? 0.45 : 0.25"
        :glow="isLight ? 0.6 : 0.85"
        :brightness="isLight ? 1.1 : 1.35"
        :variation="0.18"
        :grain="0.4"
        :quality="0.68"
        :mouse-interaction="false"
        :opacity="isLight ? 0.42 : 0.62"
      />
      <div class="stats-shade" />
    </div>

    <div class="wrap stats-inner">
      <p class="stats-kicker">
        <span>STRUCTURAL FACTS</span>
        <i aria-hidden="true" />
        <span>结构性事实</span>
      </p>

      <div class="stats-grid">
        <AnimatedContent
          v-for="(s, i) in SITE_STATS"
          :key="s.label"
          class-name="stat-cell"
          :delay="0.08 * i"
          :distance="36"
          :duration="0.8"
          :blur="4"
          :threshold="0.1"
        >
          <div class="stat">
            <span class="stat-no" aria-hidden="true">0{{ i + 1 }}</span>
            <div class="stat-num">
              <CountUp
                :to="s.to"
                :from="0"
                :suffix="s.suffix"
                mode="roll"
                :duration="1.8"
                :delay="i * 0.06"
                trigger="view"
                replay-on-hover
              />
            </div>
            <p class="stat-label">{{ s.label }}</p>
          </div>
        </AnimatedContent>
      </div>
    </div>
  </section>
</template>
