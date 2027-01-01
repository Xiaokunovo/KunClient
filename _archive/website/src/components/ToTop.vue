<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue';

const visible = ref(false);
let raf = 0;

const measure = () => {
  raf = 0;
  visible.value = window.scrollY > 720;
};

const onScroll = () => {
  if (!raf) raf = requestAnimationFrame(measure);
};

const toTop = () => {
  const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
  window.scrollTo({ top: 0, behavior: reduce ? 'auto' : 'smooth' });
};

onMounted(() => {
  measure();
  window.addEventListener('scroll', onScroll, { passive: true });
});

onBeforeUnmount(() => {
  if (raf) cancelAnimationFrame(raf);
  window.removeEventListener('scroll', onScroll);
});
</script>

<template>
  <button
    type="button"
    class="to-top"
    :class="{ 'is-visible': visible }"
    aria-label="回到顶部"
    title="回到顶部"
    @click="toTop"
  >
    <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <path d="M12 19V5" />
      <path d="m5.5 11.5 6.5-6.5 6.5 6.5" />
    </svg>
    <span class="to-top__ring" aria-hidden="true" />
  </button>
</template>
