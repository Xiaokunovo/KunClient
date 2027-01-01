<script setup lang="ts">
withDefaults(
  defineProps<{
    href?: string;
    compact?: boolean;
  }>(),
  { href: '/', compact: false }
);
</script>

<template>
  <a :href="href" class="brand" aria-label="KunClient 首页">
    <span class="brand-seal" aria-hidden="true">
      <span>坤</span>
    </span>
    <span class="brand-text">
      <span class="brand-name">坤<em>Client</em></span>
      <span v-if="!compact" class="brand-sub">FLASH TOOLKIT · 2027</span>
    </span>
  </a>
</template>
