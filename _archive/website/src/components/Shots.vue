<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { useTheme } from '@/composables/useTheme';
import Aurora from './vuebits/Aurora.vue';
import ScrollReveal from './vuebits/ScrollReveal.vue';
import BlurText from './vuebits/BlurText.vue';
import GlareHover from './vuebits/GlareHover.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const { theme } = useTheme();
const isLight = computed(() => theme.value === 'light');

const SHOTS = [
  {
    key: 'edl',
    src: '/shots/edl.png?v=1.0.0-real1',
    title: 'Qualcomm · EDL 9008',
    desc: '读取分区表 → 勾选 → 写入，右侧操作日志与设备信息逐步记录；分区保护、自动重启与兼容签名按机型生效。',
    span: 'a',
    alt: 'KunClient 1.0.15 的 EDL 刷机界面：模式与选项、分区表区域、右侧操作日志与设备信息',
  },
  {
    key: 'mtk',
    src: '/shots/mtk.png?v=1.0.0-real1',
    title: 'MediaTek · BROM',
    desc: 'BROM 模式下选择 MTK 刷机包 / DA / Preloader，解析 scatter 后分区表可视化勾选读取、写入与擦除。',
    span: 'b',
    alt: 'KunClient 1.0.15 的 MTK 模式界面：MTK 端口、刷机包与引导文件选择、分区表与操作日志',
  },
  {
    key: 'tools',
    src: '/shots/tools.png?v=1.0.0-real1',
    title: '安卓工具箱',
    desc: '命令行、APK 管理、文件传输、投屏、GPT 分区、OFP / OPS 解包、Super 合并、OCDT 生成、固件校验与云端驱动，按分组直达。',
    span: 'c',
    alt: 'KunClient 1.0.15 的安卓工具箱页：常用通道与固件专用工具卡片',
  },
  {
    key: 'settings',
    src: '/shots/settings.png?v=1.0.0-real1',
    title: '设置',
    desc: '深浅色、主题色、节日装饰、新年元素、界面字体与刷机选项集中管理，改完即生效。',
    span: 'd',
    alt: 'KunClient 1.0.15 的设置弹层：外观、主题色、节日装饰、新年元素与界面字体',
  },
] as const;

const shotsLede =
  '高通 EDL 与联发科 MTK 是两套底层协议，但分区表、勾选方式、进度与日志的读法是一致的 —— 换机型不用重新学一遍。下面都是 1.0.15 正式版（2027 新岁雅致风）的实际界面。';

const current = ref<number | null>(null);

const open = (i: number) => {
  current.value = i;
};
const close = () => {
  current.value = null;
};
const onKey = (e: KeyboardEvent) => {
  if (e.key === 'Escape' && current.value !== null) close();
};

watch(current, (v) => {
  document.body.style.overflow = v !== null ? 'hidden' : '';
});

onMounted(() => window.addEventListener('keydown', onKey));
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey);
  document.body.style.overflow = '';
});
</script>

<template>
  <section id="shots" class="sec sec-shots">
    <div class="shots-bg" aria-hidden="true">
      <Aurora
        :color-stops="isLight ? ['#ff8a5c', '#f6c77a', '#e8a2a8'] : ['#ff5a36', '#f4b45f', '#7a3348']"
        :amplitude="0.95"
        :blend="0.55"
        :speed="0.72"
        :glow="isLight ? 0.3 : 0.45"
        :brightness="0.95"
        :height="0.42"
        :scale="1.15"
        :layers="1"
        :mouse-interaction="false"
        :opacity="isLight ? 0.36 : 0.6"
      />
      <div class="shots-shade" />
    </div>

    <div class="wrap shots-wrap">
      <div class="sec-head">
        <span class="eyebrow">
          <i>04</i>
          <span>界面一览</span>
          <b aria-hidden="true" />
        </span>
        <ScrollReveal
          split-by="chars"
          effect="rise"
          mode="scrub"
          :enable-blur="true"
          :base-opacity="0.16"
          :base-rotation="0"
          :blur-strength="7"
          :base-offset="8"
          :stagger="0.022"
          :duration="0.72"
          container-class-name="h-section sr-heading"
          word-animation-end="center center"
          rotation-end="top 85%"
        >
          两条芯片线，同一套界面
        </ScrollReveal>
        <BlurText
          class-name="lede"
          :text="shotsLede"
          animate-by="chars"
          :delay="5"
          :step-duration="0.22"
          :blur="6"
          :distance="14"
          :threshold="0.05"
          easing="easeOut"
        />
      </div>

      <div class="shots-grid">
        <AnimatedContent
          v-for="(s, i) in SHOTS"
          :key="s.key"
          :class-name="`shot-cell shot-cell--${s.span}`"
          :delay="0.05 + i * 0.04"
          :distance="52"
          :duration="0.95"
          :blur="5"
          :scale="0.972"
          :threshold="0.06"
        >
          <figure class="shot-fig">
            <GlareHover
              width="100%"
              height="auto"
              border-radius="18px"
              :glare-color="isLight ? '#ffd0a0' : '#ffd6a3'"
              :glare-opacity="isLight ? 0.32 : 0.2"
              :glare-angle="-32"
              :glare-size="52"
              variant="streak"
              :transition-duration="700"
              class-name="shot-glare"
            >
              <button type="button" class="win" :aria-label="`放大查看：${s.title}`" @click="open(i)">
                <span class="win-bar">
                  <span class="win-dots" aria-hidden="true"><i /><i /><i /></span>
                  <span class="win-title">KunClient — {{ s.title }}</span>
                  <span class="win-expand" aria-hidden="true">
                    <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                      <path d="M9 4H4v5M15 4h5v5M9 20H4v-5M15 20h5v-5" />
                    </svg>
                  </span>
                </span>
                <span class="win-body">
                  <img :src="s.src" :alt="s.alt" width="1280" height="800" loading="lazy" decoding="async" />
                </span>
              </button>
            </GlareHover>
            <figcaption class="shot-note">
              <b>{{ s.title }}</b>
              <span>{{ s.desc }}</span>
            </figcaption>
          </figure>
        </AnimatedContent>
      </div>
    </div>

    <Teleport to="body">
      <Transition name="lightbox">
        <div
          v-if="current !== null"
          class="lightbox"
          role="dialog"
          aria-modal="true"
          :aria-label="SHOTS[current].title"
          @click.self="close"
        >
          <button type="button" class="lightbox__close" aria-label="关闭预览" @click="close">
            <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round">
              <path d="M6 6l12 12M18 6 6 18" />
            </svg>
          </button>
          <div class="lightbox__win">
            <div class="win-bar">
              <span class="win-dots" aria-hidden="true"><i /><i /><i /></span>
              <span class="win-title">KunClient — {{ SHOTS[current].title }}</span>
            </div>
            <div class="lightbox__img">
              <img :src="SHOTS[current].src" :alt="SHOTS[current].alt" width="1280" height="800" />
            </div>
          </div>
          <p class="lightbox__cap">
            <b>{{ SHOTS[current].title }}</b>
            <span>{{ SHOTS[current].desc }}</span>
          </p>
        </div>
      </Transition>
    </Teleport>
  </section>
</template>
