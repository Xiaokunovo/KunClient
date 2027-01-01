<script setup lang="ts">
import { computed } from 'vue';
import { CONSOLE_URL, stageCopy, type SiteInfo, type VersionInfo } from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import Threads from './vuebits/Threads.vue';
import SplitText from './vuebits/SplitText.vue';
import BlurText from './vuebits/BlurText.vue';
import ShinyText from './vuebits/ShinyText.vue';
import TiltedCard from './vuebits/TiltedCard.vue';
import StarBorder from './vuebits/StarBorder.vue';
import LogoLoop from './vuebits/LogoLoop.vue';

const props = defineProps<{ info: VersionInfo; site: SiteInfo }>();
const { theme } = useTheme();
const isLight = computed(() => theme.value === 'light');

const copy = computed(() => stageCopy(props.site));
const open = computed(() => props.site.downloadEnabled !== false);

const heroSub =
  '接上设备后自动判断它处在 ADB、Fastboot 还是 EDL 9008，联发科机型走 BROM。读分区表、勾选分区、解析固件、写入并复位 —— 全在同一个窗口里。';

const protocols = [
  { title: 'EDL 9008', sub: '高通底层写入' },
  { title: 'FASTBOOT', sub: '槽位识别与快刷' },
  { title: 'MTK BROM', sub: '联发科刷写通道' },
  { title: 'ADB', sub: '应用 / 文件 / 命令行' },
  { title: 'OFP · OPS', sub: '欧加线刷固件' },
  { title: 'SCATTER', sub: 'MTK 分区布局' },
];
</script>

<template>
  <section id="top" class="hero">
    <div class="hero-bg" aria-hidden="true">
      <Threads
        class-name="hero-threads"
        :color="isLight ? '#d9572a' : '#ff6a3d'"
        :accent-color="isLight ? '#d99a3c' : '#f3b661'"
        :amplitude="1.5"
        :distance="0.32"
        :line-count="46"
        :thickness="0.85"
        :softness="1.2"
        :speed="0.45"
        :waves="1"
        :fray="0.45"
        :angle="26"
        :parting="0.05"
        :taper="0.85"
        :brightness="isLight ? 1.05 : 1.25"
        :opacity="isLight ? 0.55 : 0.72"
        :enable-mouse-interaction="true"
        :seed="7"
      />
      <div class="hero-grid" />
      <div class="hero-glow" />
      <div class="hero-vignette" />
    </div>

    <div class="wrap hero-wrap">
      <div class="hero-inner">
        <div class="hero-copy">
          <div class="hero-kicker">
            <span class="hero-pill" :class="{ 'is-closed': !open }">
              <i class="hero-pill__dot" aria-hidden="true" />
              <ShinyText
                v-if="open"
                :text="`v${info.version} · ${copy.pill}`"
                :speed="3.4"
                :color="isLight ? '#5a3a1e' : '#f2e8d8'"
                :shine-color="isLight ? '#b45309' : '#ffd08a'"
                :shine-width="34"
                :glow="isLight ? 0 : 0.35"
              />
              <span v-else>内测中 · 暂不开放下载</span>
            </span>
            <span class="hero-fest"><i aria-hidden="true" />2027 · 新岁启封</span>
          </div>

          <h1 class="hero-title" aria-label="把设备从砖里救回来">
            <SplitText
              text="把设备"
              tag="span"
              class-name="hero-line hero-line1"
              split-type="chars"
              effect="rise"
              trigger="load"
              text-align="left"
              :delay="60"
              :duration="1.05"
              :mask="true"
              :threshold="0"
            />
            <span class="hero-line2">
              <SplitText
                text="从砖里救回来"
                tag="span"
                class-name="hero-line hero-line2__inner"
                split-type="chars"
                effect="rise"
                trigger="load"
                text-align="left"
                :delay="72"
                :duration="1.05"
                :mask="true"
                :threshold="0"
              />
            </span>
          </h1>

          <p class="hero-tag">
            <span aria-hidden="true">//</span>QUALCOMM · MEDIATEK / EDL · FASTBOOT · BROM
          </p>

          <BlurText
            class-name="hero-sub"
            :text="heroSub"
            animate-by="chars"
            :delay="9"
            :step-duration="0.26"
            :blur="8"
            :distance="18"
            trigger="view"
            :threshold="0.05"
            easing="easeOut"
          />

          <div class="hero-cta">
            <a
              v-if="open"
              :href="info.downloadUrl"
              class="cta-star-link"
              target="_blank"
              rel="noreferrer"
              aria-label="加入 QQ 群获取安装包"
            >
              <StarBorder
                as="span"
                class-name="cta-star"
                :theme="theme"
                :color="isLight ? '#e0562a' : '#ff6a3d'"
                :trail-color="isLight ? '#e9a23b' : '#ffd08a'"
                :background-color="isLight ? '#fff8ee' : '#180e0a'"
                :text-color="isLight ? '#3a1c0c' : '#fff3e4'"
                :border-color="isLight ? 'rgba(205,90,40,.30)' : 'rgba(255,130,80,.28)'"
                :radius="999"
                :thickness="1.3"
                :duration="3.8"
                :trail-length="0.32"
                :glow="0.85"
                :stars="2"
                sparkle
              >
                加入 QQ 群获取
                <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                  <path d="M5 12h14M13 6l6 6-6 6" />
                </svg>
              </StarBorder>
            </a>
            <span v-else class="btn btn-lg btn-muted" aria-disabled="true">内测中 · 暂不开放下载</span>

            <a :href="CONSOLE_URL" class="btn btn-lg btn-ghost">
              进入控制台
              <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M9 6l6 6-6 6" />
              </svg>
            </a>
            <a href="#plans" class="btn btn-lg btn-quiet">查看订阅方案</a>
          </div>

          <p class="hero-note">
            单文件约 35.5 MB · Windows 10 / 11 64 位 · 无需额外运行时 · 订阅解锁全部功能
          </p>
        </div>

        <div class="hero-stage">
          <div class="hero-orbit hero-orbit--one" aria-hidden="true" />
          <div class="hero-orbit hero-orbit--two" aria-hidden="true" />
          <div class="hero-stage__glow" aria-hidden="true" />

          <span class="hero-chip hero-chip--1" aria-hidden="true"><i />EDL 9008</span>
          <span class="hero-chip hero-chip--2" aria-hidden="true"><i />BROM</span>
          <span class="hero-chip hero-chip--3" aria-hidden="true"><i />FASTBOOT</span>

          <TiltedCard
            class-name="hero-tilt"
            image-src="/shots/device-home.png?v=1.0.0-real1"
            alt-text="KunClient 1.0.15 设备主页：本机设备、Bootloader、就绪检查、最近刷机记录与执行日志"
            caption-text=""
            container-width="100%"
            container-height="100%"
            image-width="100%"
            image-height="100%"
            :radius="20"
            :rotate-amplitude="8"
            :scale-on-hover="1.025"
            :glare="isLight ? 0.2 : 0.35"
            :glare-color="isLight ? '#ffe0b0' : '#ffd6a3'"
            :shadow="0.55"
            :floating="true"
            :gyroscope="false"
            :flip-on-click="false"
            :show-tooltip="false"
            :intro="true"
            :intro-delay="180"
          />
          <p class="hero-caption">
            设备主页 · v{{ open ? info.version : '1.0.15' }} 实际界面
          </p>
        </div>
      </div>
    </div>

    <div class="proto-marquee">
      <LogoLoop
        :logos="protocols as any"
        :speed="42"
        :logo-height="46"
        :gap="14"
        :pause-on-hover="true"
        :hover-speed="12"
        fade-out
        :fade-out-width="0.1"
        :scale-on-hover="true"
        aria-label="支持的协议与刷写模式"
      >
        <template #renderItem="{ item }">
          <span class="proto-chip">
            <b>{{ item.title }}</b>
            <i aria-hidden="true" />
            <span>{{ item.sub }}</span>
          </span>
        </template>
      </LogoLoop>
    </div>
  </section>
</template>
