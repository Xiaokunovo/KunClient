<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { API_BASE, CONSOLE_URL, FALLBACK_PLANS, type SubPlan } from '@/lib/data';
import { useTheme } from '@/composables/useTheme';
import SectionHead from './SectionHead.vue';
import SpotlightCard from './vuebits/SpotlightCard.vue';
import ShinyText from './vuebits/ShinyText.vue';
import AnimatedContent from './vuebits/AnimatedContent.vue';

function formatYuan(cents: number) {
  const v = cents / 100;
  return Number.isInteger(v) ? String(v) : v.toFixed(2);
}

function formatDate(iso?: string | null) {
  if (!iso) return '—';
  const d = new Date(String(iso));
  if (Number.isNaN(d.getTime())) return String(iso).slice(0, 10);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

const SOURCE_LABEL: Record<string, string> = {
  afdian: '爱发电',
  order: '在线支付',
  redeem: '兑换码',
  trial: '免费试用',
  admin: '管理员开通',
  legacy: '历史会员',
  key: '卡密激活',
};

function sourceLabel(source?: string | null) {
  const key = String(source || '').toLowerCase();
  return SOURCE_LABEL[key] || String(source || '');
}

interface EntSubscription {
  status?: string;
  planCode?: string;
  planName?: string;
  periodEnd?: string | null;
  daysLeft?: number;
  source?: string;
  permanent?: boolean;
}

interface Entitlement {
  licensed?: boolean;
  reason?: string;
  enforced?: boolean;
  isStaff?: boolean;
  subscription?: EntSubscription | null;
  trial?: { enabled?: boolean; days?: number; eligible?: boolean; used?: boolean } | null;
}

type SubState =
  | { kind: 'loading' }
  | { kind: 'guest'; expired?: boolean }
  | { kind: 'error'; message: string }
  | { kind: 'ready'; username: string; ent: Entitlement };

const plans = ref<SubPlan[]>([...FALLBACK_PLANS]);
const { theme } = useTheme();
const sub = ref<SubState>({ kind: 'loading' });
const reloadAt = ref(0);
let loadSeq = 0;

const isRec = (p: SubPlan) => p.code === 'yearly' || p.badge === '推荐';

async function loadSub() {
  const token = (() => {
    try {
      return localStorage.getItem('kun_token') || '';
    } catch {
      return '';
    }
  })();

  if (!token) {
    sub.value = { kind: 'guest' };
    return;
  }

  const seq = ++loadSeq;
  if (sub.value.kind !== 'ready') sub.value = { kind: 'loading' };

  try {
    const r = await fetch(`${API_BASE}/api/profile`, {
      headers: { Authorization: `Bearer ${token}` },
    });
    if (seq !== loadSeq) return;
    if (r.status === 401) {
      sub.value = { kind: 'guest', expired: true };
      return;
    }
    const d = await r.json().catch(() => null);
    if (!r.ok || !d?.success || !d?.data) {
      throw new Error(d?.message || `获取订阅状态失败（HTTP ${r.status}）`);
    }
    const ent = d.data.entitlement as Entitlement | undefined;
    if (!ent) throw new Error('服务端未返回订阅状态');
    if (seq === loadSeq) {
      sub.value = { kind: 'ready', username: String(d.data.username || ''), ent };
    }
  } catch (e: any) {
    if (seq === loadSeq) {
      sub.value = { kind: 'error', message: e?.message || '网络异常，请稍后重试' };
    }
  }
}

const onStorage = (e: StorageEvent) => {
  if (e.key === 'kun_token' || e.key === null) loadSub();
};
const onFocus = () => loadSub();

onMounted(async () => {
  loadSub();
  window.addEventListener('storage', onStorage);
  window.addEventListener('focus', onFocus);

  try {
    const r = await fetch(`${API_BASE}/api/v2/subscription/plans`);
    const d = (await r.json()) as { success?: boolean; data?: SubPlan[] };
    if (!d?.success || !Array.isArray(d.data) || !d.data.length) return;
    const next = d.data.filter((p) => p && p.code && p.name && p.priceCents >= 0);
    if (next.length) plans.value = next;
  } catch {
    /* 使用兜底套餐 */
  }
});

watch(reloadAt, () => loadSub());

onBeforeUnmount(() => {
  window.removeEventListener('storage', onStorage);
  window.removeEventListener('focus', onFocus);
});

interface ReadyView {
  cardCls: string;
  badgeCls: string;
  badge: string;
  title: string;
  meta: string;
  note: string;
  sideMain: string;
  sideLabel: string;
  sideMuted: boolean;
  hasSide: boolean;
}

const readyView = computed<ReadyView | null>(() => {
  if (sub.value.kind !== 'ready') return null;
  const { ent, username } = sub.value;
  void username;
  const plan = ent.subscription || null;
  const trial = ent.trial || {};
  const live = !!(ent.licensed && plan && (plan.permanent || Number(plan.daysLeft || 0) > 0));

  let cardCls = '';
  let badgeCls = '';
  let badge = '';
  let title = '';
  let meta = '';
  let note = '';
  let sideMain = '0';
  let sideLabel = '剩余天数';
  let sideMuted = false;
  let hasSide = true;

  if (ent.isStaff) {
    badgeCls = 'info';
    badge = '管理员账号';
    title = '免订阅，全部功能可用';
    meta = '管理员与开发者账号自动拥有全部权限，无需开通订阅。';
    sideMain = '∞';
    sideLabel = '免订阅';
  } else if (ent.enforced === false) {
    badgeCls = 'warn';
    badge = '订阅校验已关闭';
    title = '当前全部功能开放使用';
    meta = '作者已临时关闭订阅校验，所有账号都可以直接使用设备与刷机功能。';
    sideMain = '—';
    sideLabel = '无需订阅';
    sideMuted = true;
  } else if (live && plan) {
    const trialing = plan.status === 'trialing';
    cardCls = 'on';
    badgeCls = trialing ? 'info' : 'ok';
    badge = trialing ? '试用中' : '订阅有效';
    title = plan.planName || (trialing ? '免费试用' : '订阅');
    const srcSuffix = plan.source && plan.source !== 'trial' ? ` · ${sourceLabel(plan.source)}` : '';
    if (plan.permanent) {
      meta = `永久有效${srcSuffix}`;
      sideMain = '永久';
      sideLabel = '有效期';
    } else {
      const days = Number(plan.daysLeft || 0);
      meta = `有效期至 ${formatDate(plan.periodEnd)}${srcSuffix}`;
      sideMain = String(days);
      sideLabel = '剩余天数';
      if (days <= 7) note = '订阅即将到期，续费后到期时间会自动叠加。';
    }
  } else if (plan) {
    cardCls = 'bad';
    badgeCls = 'bad';
    badge = '已到期';
    title = '订阅已到期';
    meta = `${plan.planName ? `${plan.planName} · ` : ''}到期时间 ${formatDate(plan.periodEnd)}${
      plan.source && plan.source !== 'trial' ? ` · ${sourceLabel(plan.source)}` : ''
    }`;
    note = ent.reason || '续费后即可恢复设备与刷机功能，剩余数据不受影响。';
    sideMuted = true;
  } else {
    badge = '未开通';
    title = '还没有开通订阅';
    meta = ent.reason || '设备与刷机功能需要订阅后使用。';
    sideMuted = true;
  }

  if (!ent.isStaff && ent.enforced !== false && trial.enabled && trial.eligible) {
    const trialTip = `每个账号可领取一次 ${Number(trial.days || 0)} 天免费试用，可在控制台「订阅」页领取。`;
    note = note ? `${note} ${trialTip}` : trialTip;
  }

  return { cardCls, badgeCls, badge, title, meta, note, sideMain, sideLabel, sideMuted, hasSide };
});
</script>

<template>
  <section id="plans" class="sec sec-plans">
    <div class="wrap">
      <SectionHead
        index="06"
        kicker="订阅方案"
        title="订阅解锁全部功能"
        lede="KunClient 采用订阅制：登录账号并开通订阅后，解锁全部设备与刷机功能。到期前续费会自动叠加时长，登录后可在本页直接查看当前订阅状态与到期时间。"
      />

      <!-- 我的订阅状态 -->
      <AnimatedContent class-name="my-sub-wrap" :delay="0.04" :distance="28" :duration="0.75" :blur="4" :threshold="0.05">
        <SpotlightCard
          class-name="sc-card my-sub-card"
          :class="sub.kind === 'ready' ? readyView?.cardCls : ''"
          :theme="theme"
          spotlight-color="#f4b45f"
          :intensity="0.12"
          :spotlight-size="360"
          :border-glow="0.5"
          :proximity="100"
          :grain="0.18"
        >
          <div v-if="sub.kind === 'loading'" class="my-sub" aria-busy="true">
            <div class="my-sub-main">
              <div class="my-sub-top">
                <span class="my-sub-kicker">我的订阅</span>
              </div>
              <div class="my-sub-loading"><i aria-hidden="true" />正在读取订阅状态…</div>
            </div>
          </div>

          <div v-else-if="sub.kind === 'guest'" class="my-sub">
            <div class="my-sub-main">
              <div class="my-sub-top">
                <span class="my-sub-kicker">我的订阅</span>
                <span class="my-sub-badge">{{ sub.expired ? '登录已过期' : '未登录' }}</span>
              </div>
              <div class="my-sub-title">{{ sub.expired ? '登录状态已过期' : '登录后查看我的订阅状态' }}</div>
              <div class="my-sub-meta">
                {{
                  sub.expired
                    ? '请在控制台重新登录，返回本页后会自动同步你的订阅状态与到期时间。'
                    : '在控制台登录后，本页会自动显示你的订阅状态、到期时间与剩余天数。'
                }}
              </div>
              <div class="my-sub-actions">
                <a :href="CONSOLE_URL" class="btn btn-sm btn-primary">
                  {{ sub.expired ? '前往控制台重新登录' : '前往控制台登录' }}
                </a>
              </div>
            </div>
          </div>

          <div v-else-if="sub.kind === 'error'" class="my-sub is-bad">
            <div class="my-sub-main">
              <div class="my-sub-top">
                <span class="my-sub-kicker">我的订阅</span>
                <span class="my-sub-badge is-bad">获取失败</span>
              </div>
              <div class="my-sub-title">订阅状态暂时无法获取</div>
              <div class="my-sub-meta">{{ sub.message }}</div>
              <div class="my-sub-actions">
                <button type="button" class="btn btn-sm btn-ghost" @click="reloadAt += 1">重新获取</button>
              </div>
            </div>
          </div>

          <div v-else-if="readyView" class="my-sub">
            <div class="my-sub-main">
              <div class="my-sub-top">
                <span class="my-sub-kicker">我的订阅</span>
                <span class="my-sub-badge" :class="readyView.badgeCls ? `is-${readyView.badgeCls}` : ''">{{ readyView.badge }}</span>
                <span v-if="sub.kind === 'ready' && sub.username" class="my-sub-user">账号 {{ sub.username }}</span>
              </div>
              <div class="my-sub-title">{{ readyView.title }}</div>
              <div v-if="readyView.meta" class="my-sub-meta">{{ readyView.meta }}</div>
              <div v-if="readyView.note" class="my-sub-note">{{ readyView.note }}</div>
            </div>
            <div v-if="readyView.hasSide" class="my-sub-side" :class="{ 'is-muted': readyView.sideMuted }">
              <b>{{ readyView.sideMain }}</b>
              <span>{{ readyView.sideLabel }}</span>
            </div>
          </div>
        </SpotlightCard>
      </AnimatedContent>

      <!-- 套餐 -->
      <div class="plans-grid">
        <AnimatedContent
          v-for="(p, i) in plans"
          :key="p.code"
          class-name="plan-cell"
          :delay="0.08 + i * 0.08"
          :distance="40"
          :duration="0.85"
          :blur="5"
          :threshold="0.05"
        >
          <SpotlightCard
            class-name="sc-card plan-card"
            :class="{ 'is-rec': isRec(p) }"
            :theme="theme"
            :spotlight-color="isRec(p) ? '#ffb45a' : '#6b7280'"
            :intensity="isRec(p) ? 0.19 : 0.1"
            :spotlight-size="380"
            :border-glow="isRec(p) ? 0.7 : 0.35"
            :proximity="110"
            :grain="0.2"
          >
            <div class="plan-top">
              <span class="plan-name">{{ p.name }}</span>
              <span v-if="p.badge" class="plan-badge">
                <ShinyText
                  :text="p.badge"
                  :speed="3"
                  :color="theme === 'light' ? '#8a4a12' : '#ffd79d'"
                  :shine-color="theme === 'light' ? '#d97706' : '#ffffff'"
                  :shine-width="36"
                />
              </span>
            </div>
            <div class="plan-price">
              <b><small>¥</small>{{ formatYuan(p.priceCents) }}</b>
              <span>/ {{ p.durationDays }} 天</span>
            </div>
            <p class="plan-sub">
              {{ isRec(p) ? `${p.durationDays} 天有效期，平均每月更划算` : `${p.durationDays} 天有效期，到期前可续费叠加` }}
            </p>
            <ul class="plan-feats">
              <li>解锁全部设备与刷机功能</li>
              <li>控制台、客户端与官网账号互通</li>
              <li>刷机记录与云端引导同步</li>
              <li>支持爱发电开通 / 订单号认领 / 兑换码</li>
            </ul>
            <a
              :href="p.afdianUrl"
              target="_blank"
              rel="noreferrer"
              class="btn btn-block"
              :class="isRec(p) ? 'btn-primary' : 'btn-ghost'"
            >
              去爱发电开通
              <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <path d="M7 17 17 7M9 7h8v8" />
              </svg>
            </a>
          </SpotlightCard>
        </AnimatedContent>
      </div>

      <p class="plans-note">
        付款留言填写登录用户名或已绑定的爱发电昵称会自动到账；已付款未到账可在客户端「订阅」窗口填写订单号认领，也可使用兑换码开通。
        <a :href="CONSOLE_URL">前往控制台管理订阅</a>
      </p>
    </div>
  </section>
</template>
