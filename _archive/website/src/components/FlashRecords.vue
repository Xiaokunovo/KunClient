<script setup lang="ts">
import { CONSOLE_URL, FLASH_FEATURES } from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import SectionHead from './SectionHead.vue';
import SpotlightCard from './vuebits/SpotlightCard.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const { theme } = useTheme();
</script>

<template>
  <section id="records" class="sec sec-records">
    <div class="wrap">
      <SectionHead
        index="08"
        kicker="刷机记录"
        title="每一次刷写，都留有迹可循"
        lede="从 1.0.0 起，Rust 客户端会在刷机或擦除结束后自动把操作记录到云端，并与你的账号绑定。"
      />

      <div class="records-grid">
        <AnimatedContent
          v-for="(f, i) in FLASH_FEATURES"
          :key="f.title"
          class-name="record-cell"
          :delay="0.04 + i * 0.06"
          :distance="38"
          :duration="0.82"
          :blur="5"
          :threshold="0.06"
        >
          <SpotlightCard
            class-name="sc-card record-card"
            :theme="theme"
            :spotlight-color="['#ff6a3d', '#f4b45f', '#5fe3c0', '#ff6a3d'][i % 4]"
            :intensity="0.15"
            :spotlight-size="300"
            :border-glow="0.5"
            :proximity="90"
            :grain="0.2"
          >
            <div class="record-top">
              <span class="record-tag">{{ f.tag }}</span>
              <span class="record-no" aria-hidden="true">0{{ i + 1 }}</span>
            </div>
            <h3>{{ f.title }}</h3>
            <p>{{ f.desc }}</p>
          </SpotlightCard>
        </AnimatedContent>
      </div>

      <AnimatedContent :delay="0.08" :distance="30" :duration="0.8" :blur="4" :threshold="0.08">
        <aside class="rust-note">
          <div class="rust-note__mark" aria-hidden="true">
            <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
              <path d="M12 3 4.5 6v6c0 4.4 3.1 7.4 7.5 9 4.4-1.6 7.5-4.6 7.5-9V6L12 3Z" />
              <path d="m8.8 12.2 2.1 2.1 4.3-4.4" />
            </svg>
          </div>
          <div class="rust-note__body">
            <span class="rust-note__pill">Rust 客户端限定</span>
            <p>
              刷机记录只来自 <strong>1.0.0 及之后的 Rust 客户端</strong>；旧版 C++（4.x）客户端没有上报点，服务端也会拒收非 Rust 来源的记录——所以表里的每一条都来自同一套可信链路。
            </p>
            <a :href="CONSOLE_URL">前往控制台查看我的记录
              <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M5 12h14M13 6l6 6-6 6" />
              </svg>
            </a>
          </div>
        </aside>
      </AnimatedContent>
    </div>
  </section>
</template>
