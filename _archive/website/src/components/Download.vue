<script setup lang="ts">
import { computed } from 'vue';
import {
  CONSOLE_URL,
  DOWNLOAD_CLOSED_DESC,
  DOWNLOAD_CLOSED_TITLE,
  QQ_GROUP_URL,
  STEPS,
  type SiteInfo,
  type VersionInfo,
} from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import SectionHead from './SectionHead.vue';
import SpotlightCard from './vuebits/SpotlightCard.vue';
import StarBorder from './vuebits/StarBorder.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';
import FadeContent from './vuebits/FadeContent.vue';

const props = defineProps<{ info: VersionInfo; site: SiteInfo }>();
const { theme } = useTheme();
const open = computed(() => props.site.downloadEnabled !== false);
const isLight = computed(() => theme.value === 'light');
</script>

<template>
  <section id="download" class="sec sec-download">
    <div class="wrap">
      <template v-if="!open">
        <SectionHead index="05" kicker="下载安装" :title="DOWNLOAD_CLOSED_TITLE" :lede="DOWNLOAD_CLOSED_DESC" />
      </template>

      <template v-else>
        <SectionHead
          index="05"
          kicker="下载安装"
          title="三步开始使用"
          lede="安装包只在 QQ 群文件区分发；请始终下载最新版以获得完整功能与登录支持。"
        />

        <div class="dl-grid">
          <div class="dl-steps">
            <AnimatedContent
              v-for="(s, i) in STEPS"
              :key="s.title"
              :delay="0.04 + i * 0.07"
              :distance="34"
              :duration="0.8"
              :blur="4"
              :threshold="0.08"
            >
              <div class="step">
                <span class="step-num">{{ String(i + 1).padStart(2, '0') }}</span>
                <div class="step-body">
                  <h3>{{ s.title }}</h3>
                  <p>
                    {{ s.desc }}
                    <template v-if="i === 1">
                      <a :href="CONSOLE_URL">前往控制台注册账号</a>
                    </template>
                  </p>
                </div>
              </div>
            </AnimatedContent>

            <AnimatedContent :delay="0.25" :distance="34" :duration="0.8" :blur="4" :threshold="0.08">
              <div class="step step-warn">
                <span class="step-num">!</span>
                <div class="step-body">
                  <h3>遇到问题？</h3>
                  <p>
                    登录失败或提示版本过低，在本页重新下载最新版本即可；使用中的疑问可在控制台反馈，或邮件联系站长。
                  </p>
                </div>
              </div>
            </AnimatedContent>
          </div>

          <div class="dl-release">
            <AnimatedContent :delay="0.12" :distance="46" :duration="0.9" :blur="5" :threshold="0.06">
              <SpotlightCard
                class-name="sc-card release-card"
                :theme="theme"
                spotlight-color="#ff6a3d"
                :intensity="0.17"
                :spotlight-size="420"
                :border-glow="0.6"
                :proximity="120"
                :grain="0.22"
              >
                <span class="release-seal" aria-hidden="true">新岁</span>
                <div class="release-head">
                  <div class="release-ver">
                    <span class="release-kicker">LATEST RELEASE</span>
                    <b>v{{ info.version }}</b>
                  </div>
                  <span v-if="info.forceUpdate" class="release-flag">推荐更新</span>
                </div>
                <div class="release-meta">
                  {{ info.buildDate ? `发布日期：${info.buildDate}` : '发布时间以服务器为准' }}
                </div>

                <a :href="QQ_GROUP_URL" target="_blank" rel="noreferrer" class="cta-star-link release-cta-link">
                  <StarBorder
                    as="span"
                    class-name="cta-star release-cta"
                    :theme="theme"
                    :color="isLight ? '#e0562a' : '#ff6a3d'"
                    :trail-color="isLight ? '#e9a23b' : '#ffd08a'"
                    :background-color="isLight ? '#fff8ee' : '#1b0f0a'"
                    :text-color="isLight ? '#3a1c0c' : '#fff3e4'"
                    :border-color="isLight ? 'rgba(205,90,40,.30)' : 'rgba(255,130,80,.28)'"
                    :radius="16"
                    :thickness="1.3"
                    :duration="4.2"
                    :trail-length="0.3"
                    :glow="0.8"
                    :stars="2"
                    sparkle
                  >
                    加入 QQ 群获取 · Kun awa Client qwq
                    <svg viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                      <path d="M17 8h1a4 4 0 1 1 0 8h-1M7 8H6a4 4 0 1 0 0 8h1M8 12h8" />
                    </svg>
                  </StarBorder>
                </a>

                <p class="release-alt">
                  安装包在 <strong>QQ 群文件</strong>里随版本发布；1.0.15 为单文件 exe（约 35.5 MB），已内置 platform-tools + scrcpy 投屏包与第三方许可证，双击即用。下载登录后，在控制台或客户端「订阅」窗口开通订阅即可解锁全部功能。
                </p>
                <p class="release-alt">
                  遇到群文件过期请看群公告里的最新链接；旧版 4.x 用户请直接加群下载 1.0.15 安装包。
                </p>
                <p class="release-legal">
                  仅限对本人合法拥有、或已获得所有者明确授权的设备使用；请勿用于来历不明、遗失或被盗的设备，或用于绕开设备的防盗与账号保护机制。
                </p>
              </SpotlightCard>
            </AnimatedContent>

            <FadeContent
              class-name="release-log-wrap"
              :delay="0.12"
              :duration="1.05"
              :blur="6"
              :threshold="0.04"
              ease="power2.out"
            >
              <div class="release-log">
                <div class="log-head">
                  <span class="win-dots" aria-hidden="true"><i /><i /><i /></span>
                  <span class="log-name">CHANGELOG / v{{ info.version }}</span>
                  <span class="log-badge">更新内容</span>
                </div>
                <pre class="log">{{ info.changelog?.trim() || '暂无更新说明。' }}</pre>
              </div>
            </FadeContent>
          </div>
        </div>
      </template>
    </div>
  </section>
</template>
