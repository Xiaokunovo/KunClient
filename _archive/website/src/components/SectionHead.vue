<script setup lang="ts">
import { computed } from 'vue';
import SplitText from './vuebits/SplitText.vue';
import BlurText from './vuebits/BlurText.vue';

const props = withDefaults(
  defineProps<{
    index: string;
    kicker: string;
    title: string;
    lede?: string;
    center?: boolean;
  }>(),
  { lede: '', center: false }
);

const align = computed(() => (props.center ? 'center' : 'left'));
</script>

<template>
  <div class="sec-head" :class="{ 'is-center': center }">
    <span class="eyebrow">
      <i>{{ index }}</i>
      <span>{{ kicker }}</span>
      <b aria-hidden="true" />
    </span>
    <SplitText
      :text="title"
      tag="h2"
      class-name="h-section"
      split-type="chars"
      effect="rise"
      trigger="view"
      :text-align="align"
      :delay="34"
      :duration="0.9"
      :mask="true"
      root-margin="-70px 0px"
      :threshold="0.01"
    />
    <BlurText
      v-if="lede"
      class-name="lede"
      :text="lede"
      animate-by="chars"
      :delay="5"
      :step-duration="0.22"
      :blur="6"
      :distance="14"
      :threshold="0.05"
      easing="easeOut"
    />
    <slot />
  </div>
</template>
