<script setup lang="ts">
import { computed } from 'vue';
import { ADMIN_EMAIL, ADMIN_URL, CONSOLE_URL, NAV_LINKS, type SiteInfo, type VersionInfo } from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import BrandMark from './BrandMark.vue';
import GradientText from './vuebits/GradientText.vue';

const props = defineProps<{ info: VersionInfo; site: SiteInfo }>();
const { theme } = useTheme();
const isLight = computed(() => theme.value === 'light');
const year = new Date().getFullYear();
const open = computed(() => props.site.downloadEnabled !== false);

const siteLinks = [
  ...NAV_LINKS.filter((l) => !['/terms/', '/privacy/', '/disclaimer/'].includes(l.href)),
  { href: '#shots', label: '界面一览' },
  { href: '#faq', label: '常见问题' },
];

const legalLinks = [
  { href: '/privacy/', label: '隐私政策' },
  { href: '/terms/', label: '用户协议' },
  { href: '/disclaimer/', label: '免责声明' },
];
</script>

<template>
  <footer class="footer">
    <div class="footer-glow" aria-hidden="true" />

    <div class="wrap">
      <div class="footer-top">
        <div class="footer-brand">
          <BrandMark />
          <p>面向高通与联发科设备的桌面刷机工具。从救砖到日常折腾，一个窗口完成。</p>
          <span class="footer-fest"><i aria-hidden="true" />新岁 2027 · 新岁启封 · 万事顺遂</span>
        </div>

        <nav class="footer-cols" aria-label="页脚导航">
          <div class="footer-col">
            <h4>站内</h4>
            <a v-for="l in siteLinks" :key="l.label" :href="l.href">{{ l.label }}</a>
          </div>
          <div class="footer-col">
            <h4>服务</h4>
            <a :href="CONSOLE_URL">控制台</a>
            <a :href="ADMIN_URL">管理后台</a>
            <a :href="`mailto:${ADMIN_EMAIL}`">邮箱联系</a>
            <a href="#download">下载安装</a>
          </div>
          <div class="footer-col">
            <h4>法律与合规</h4>
            <a v-for="l in legalLinks" :key="l.href" :href="l.href">{{ l.label }}</a>
          </div>
        </nav>
      </div>

      <div class="footer-mark" aria-hidden="true">
        <GradientText
          :colors="isLight ? ['#c25a17', '#a85f18', '#8f4b12', '#a85f18', '#c25a17'] : ['#ff6a3d', '#f4b45f', '#fff1d6', '#f4b45f', '#ff6a3d']"
          :animation-speed="10"
          :scale="2.4"
          :yoyo="true"
        >
          KUNCLIENT
        </GradientText>
      </div>

      <div class="footer-bottom">
        <p class="footer-note">
          KunClient 采用订阅制：登录账号并开通订阅后可使用全部功能（设备与刷机功能需有效订阅），仅限对本人合法拥有、或已获得所有者明确授权的设备使用，严禁用于来历不明、遗失或被盗的设备，严禁用于绕开设备的防盗与账号保护机制。刷机存在风险，可能导致数据丢失或设备无法开机，请在操作前备份重要数据并自行承担相应后果。详见
          <a href="/disclaimer/">《免责声明》</a>、<a href="/terms/">《用户协议》</a>与<a href="/privacy/">《隐私政策》</a>。
        </p>
        <p class="footer-copy">© {{ year }} KunClient{{ open ? ` · v${info.version}` : '' }}</p>
      </div>
    </div>
  </footer>
</template>
