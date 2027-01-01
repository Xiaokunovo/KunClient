<script setup lang="ts">
import { computed } from 'vue';
import { useTheme } from '@/composables/useTheme';

const { theme, toggleTheme } = useTheme();
const isLight = computed(() => theme.value === 'light');
const label = computed(() => (isLight.value ? '切换到深色主题' : '切换到浅色主题'));
</script>

<template>
  <button
    type="button"
    class="theme-toggle"
    :class="{ 'is-light': isLight }"
    :aria-label="label"
    :title="label"
    :aria-pressed="isLight"
    @click="toggleTheme"
  >
    <span class="theme-toggle__ico theme-toggle__ico--moon" aria-hidden="true">
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
        <path d="M20.4 14.2A8.5 8.5 0 0 1 9.8 3.6a8.5 8.5 0 1 0 10.6 10.6Z" />
      </svg>
    </span>
    <span class="theme-toggle__ico theme-toggle__ico--sun" aria-hidden="true">
      <svg viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
        <circle cx="12" cy="12" r="4.1" />
        <path d="M12 2.6v2.2M12 19.2v2.2M2.6 12h2.2M19.2 12h2.2M5.4 5.4l1.5 1.5M17.1 17.1l1.5 1.5M18.6 5.4l-1.5 1.5M6.9 17.1l-1.5 1.5" />
      </svg>
    </span>
  </button>
</template>
