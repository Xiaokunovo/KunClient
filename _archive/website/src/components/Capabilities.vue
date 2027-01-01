<script setup lang="ts">
import { CAPS } from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import SectionHead from './SectionHead.vue';
import SpotlightCard from './vuebits/SpotlightCard.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const { theme } = useTheme();
</script>

<template>
  <section id="capabilities" class="sec sec-capabilities">
    <div class="wrap">
      <SectionHead
        index="01"
        kicker="能力速览"
        title="十七个页面，收进一个窗口"
        lede="从救砖到日常折腾，刷机真正会用到的几件事，都做成了看得见的分区、勾选与日志。"
      />

      <div class="caps-grid">
        <AnimatedContent
          v-for="(c, i) in CAPS"
          :key="c.no"
          class-name="cap-cell"
          :delay="0.035 * i"
          :distance="44"
          :duration="0.85"
          :blur="6"
          :scale="0.985"
          :threshold="0.05"
        >
          <SpotlightCard
            class-name="sc-card cap-card"
            :theme="theme"
            :spotlight-color="i % 2 === 0 ? '#ff6a3d' : '#f4b45f'"
            :intensity="0.16"
            :spotlight-size="320"
            :border-glow="0.55"
            :proximity="90"
            :grain="0.22"
            :smoothing="0.35"
          >
            <div class="cap-top">
              <span class="cap-proto">{{ c.proto }}</span>
              <span class="cap-no" aria-hidden="true">{{ c.no }}</span>
            </div>
            <h3 class="cap-title">{{ c.title }}</h3>
            <p class="cap-desc">{{ c.desc }}</p>
            <span class="cap-more" aria-hidden="true">
              <span>READ</span>
              <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                <path d="M5 12h14M13 6l6 6-6 6" />
              </svg>
            </span>
          </SpotlightCard>
        </AnimatedContent>
      </div>
    </div>
  </section>
</template>
