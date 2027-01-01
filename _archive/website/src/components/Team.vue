<script setup lang="ts">
import { useTheme } from '@/composables/useTheme';
import SectionHead from './SectionHead.vue';
import SpotlightCard from './vuebits/SpotlightCard.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

const { theme } = useTheme();

const team = [
  { icon: 'dev', title: '开发者', name: '小坤ovo', sub: 'QQ: 2089449185' },
  { icon: 'server', title: '服务器支持', name: '香菜', sub: 'QQ: 3328761646' },
  { icon: 'design', title: 'UI 设计', name: '魚', sub: 'QQ: 1708315952' },
];

const thanks = [
  { name: '张天师', qq: '3098258542' },
  { name: 'Ramdisk', qq: '2669016593' },
  { name: '小楠xiaonan', qq: '487825006' },
  { name: '清辞', qq: '3756541352' },
  { name: '皓皓的小月', qq: '1541420886' },
  { name: '木尘', qq: '1742192857' },
  { name: 'A.孤刃.刷机root救砖', qq: '2701246961' },
  { name: '果仔/FDL/9008/MTKv6授权', qq: '3887438530' },
];
</script>

<template>
  <section id="about" class="sec sec-about">
    <div class="wrap">
      <SectionHead
        index="10"
        kicker="关于"
        title="由爱好者维护的工具"
        lede="KunClient 由刷机爱好者一起开发维护，服务器、界面与测试都由社区成员志愿投入。"
      />

      <div class="team-grid">
        <AnimatedContent
          v-for="(t, i) in team"
          :key="t.title"
          class-name="team-cell"
          :delay="0.05 + i * 0.07"
          :distance="38"
          :duration="0.82"
          :blur="5"
          :threshold="0.08"
        >
          <SpotlightCard
            class-name="sc-card team-card"
            :theme="theme"
            :spotlight-color="['#ff6a3d', '#f4b45f', '#5fe3c0'][i % 3]"
            :intensity="0.16"
            :spotlight-size="300"
            :border-glow="0.5"
            :proximity="90"
            :grain="0.2"
          >
            <span class="team-ico" aria-hidden="true">
              <svg v-if="t.icon === 'dev'" viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
                <path d="M8.5 8.5 5 12l3.5 3.5" />
                <path d="M15.5 8.5 19 12l-3.5 3.5" />
                <path d="M13.4 6.5 10.6 17.5" />
              </svg>
              <svg v-else-if="t.icon === 'server'" viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
                <rect x="3.5" y="4.5" width="17" height="6" rx="1.6" />
                <rect x="3.5" y="13.5" width="17" height="6" rx="1.6" />
                <path d="M7 7.5h.01M7 16.5h.01" />
              </svg>
              <svg v-else viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
                <rect x="3.5" y="4.5" width="17" height="15" rx="1.6" />
                <path d="M3.5 9h17" />
                <path d="M9.5 9v10.5" />
              </svg>
            </span>
            <h3>{{ t.title }}</h3>
            <p class="team-name">{{ t.name }}</p>
            <small>{{ t.sub }}</small>
          </SpotlightCard>
        </AnimatedContent>
      </div>

      <AnimatedContent :delay="0.08" :distance="30" :duration="0.8" :blur="4" :threshold="0.05">
        <div class="thanks">
          <div class="thanks-head">
            <span class="thanks-title">鸣谢</span>
            <span class="thanks-sub">THANKS / 社区同行者</span>
          </div>
          <div class="thanks-list">
            <div v-for="t in thanks" :key="t.name" class="thanks-item">
              <b>{{ t.name }}</b>
              <span>QQ: {{ t.qq }}</span>
            </div>
          </div>
        </div>
      </AnimatedContent>
    </div>
  </section>
</template>
