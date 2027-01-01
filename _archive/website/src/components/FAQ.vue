<script setup lang="ts">
import { computed, ref } from 'vue';
import { FAQ as FAQ_DATA, stageFaqs, type SiteInfo } from '@/lib/data';
import SectionHead from './SectionHead.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const props = defineProps<{ site: SiteInfo }>();
const items = computed(() => [...stageFaqs(props.site), ...FAQ_DATA]);
const open = ref<number | null>(0);

const toggle = (i: number) => {
  open.value = open.value === i ? null : i;
};
</script>

<template>
  <section id="faq" class="sec sec-faq">
    <div class="wrap">
      <SectionHead index="09" kicker="常见问题" title="使用前先看这里" />

      <AnimatedContent :delay="0.04" :distance="30" :duration="0.8" :blur="3" :threshold="0.03">
        <div class="faq-list">
          <div v-for="(f, i) in items" :key="f.q" class="faq-item" :class="{ 'is-open': open === i }">
            <button
              type="button"
              class="faq-q"
              :aria-expanded="open === i"
              :aria-controls="`faq-a-${i}`"
              @click="toggle(i)"
            >
              <span class="faq-no">{{ String(i + 1).padStart(2, '0') }}</span>
              <span class="faq-qt">{{ f.q }}</span>
              <span class="faq-icon" aria-hidden="true">
                <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">
                  <path d="M6 9l6 6 6-6" />
                </svg>
              </span>
            </button>
            <div :id="`faq-a-${i}`" class="faq-a">
              <div class="faq-a__inner">
                <p>{{ f.a }}</p>
              </div>
            </div>
          </div>
        </div>
      </AnimatedContent>
    </div>
  </section>
</template>
