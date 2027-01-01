"use client";

import { useEffect, useState } from "react";
import { Reveal } from "./3d/Reveal";
import { API_BASE, CONSOLE_URL, FALLBACK_PLANS, type SubPlan } from "@/lib/data";

function formatYuan(cents: number) {
  const v = cents / 100;
  return Number.isInteger(v) ? String(v) : v.toFixed(2);
}

function formatDate(iso?: string | null) {
  if (!iso) return "—";
  const d = new Date(String(iso));
  if (Number.isNaN(d.getTime())) return String(iso).slice(0, 10);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** 与控制台「我的订阅」同一套来源文案。 */
const SOURCE_LABEL: Record<string, string> = {
  afdian: "爱发电",
  order: "在线支付",
  redeem: "兑换码",
  trial: "免费试用",
  admin: "管理员开通",
  legacy: "历史会员",
  key: "卡密激活",
};

function sourceLabel(source?: string | null) {
  const key = String(source || "").toLowerCase();
  return SOURCE_LABEL[key] || String(source || "");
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
  | { kind: "loading" }
  | { kind: "guest"; expired?: boolean }
  | { kind: "error"; message: string }
  | { kind: "ready"; username: string; ent: Entitlement };

/**
 * 我的订阅状态（2026-12-26）。
 *
 * 官网与控制台同源（kunawa.cn）：控制台/客户端浏览器登录后 JWT 保存在同源
 * localStorage 的 `kun_token`，这里直接带 Bearer 调 `/api/profile`（服务端 v1 重写
 * 到 /api/v2/profile，跳过 v2 签名守卫），拿到 `data.entitlement` 渲染状态卡。
 * 未登录 / 登录过期 / 未开通 / 试用 / 有效 / 已到期 / 管理员 与服务端口径一致。
 */
export function Plans() {
  const [plans, setPlans] = useState<SubPlan[]>(FALLBACK_PLANS);
  const [sub, setSub] = useState<SubState>({ kind: "loading" });
  const [reloadAt, setReloadAt] = useState(0);

  useEffect(() => {
    let alive = true;
    fetch(`${API_BASE}/api/v2/subscription/plans`)
      .then((r) => r.json())
      .then((d: { success?: boolean; data?: SubPlan[] }) => {
        if (!alive || !d?.success || !Array.isArray(d.data) || !d.data.length) return;
        const next = d.data.filter((p) => p && p.code && p.name && p.priceCents >= 0);
        if (next.length) setPlans(next);
      })
      .catch(() => {});
    return () => { alive = false; };
  }, []);

  useEffect(() => {
    let alive = true;
    const load = () => {
      let token = "";
      try {
        token = localStorage.getItem("kun_token") || "";
      } catch {
        /* 隐私模式等场景按未登录处理 */
      }
      if (!token) {
        if (alive) setSub({ kind: "guest" });
        return;
      }
      if (alive) setSub((prev) => (prev.kind === "ready" ? prev : { kind: "loading" }));
      fetch(`${API_BASE}/api/profile`, {
        headers: { Authorization: `Bearer ${token}` },
      })
        .then(async (r) => {
          if (r.status === 401) {
            if (alive) setSub({ kind: "guest", expired: true });
            return;
          }
          const d = await r.json().catch(() => null);
          if (!r.ok || !d?.success || !d?.data) {
            throw new Error(d?.message || `获取订阅状态失败（HTTP ${r.status}）`);
          }
          const ent = d.data.entitlement as Entitlement | undefined;
          if (!ent) throw new Error("服务端未返回订阅状态");
          if (alive) {
            setSub({ kind: "ready", username: String(d.data.username || ""), ent });
          }
        })
        .catch((e) => {
          if (alive) setSub({ kind: "error", message: e?.message || "网络异常，请稍后重试" });
        });
    };

    load();
    // 在控制台 / 客户端浏览器登录、退出或续费后返回本页，自动同步最新状态
    const onStorage = (e: StorageEvent) => {
      if (e.key === "kun_token" || e.key === null) load();
    };
    const onFocus = () => load();
    window.addEventListener("storage", onStorage);
    window.addEventListener("focus", onFocus);
    return () => {
      alive = false;
      window.removeEventListener("storage", onStorage);
      window.removeEventListener("focus", onFocus);
    };
  }, [reloadAt]);

  const renderStatus = () => {
    if (sub.kind === "loading") {
      return (
        <div className="my-sub" aria-busy="true">
          <div className="my-sub-main">
            <div className="my-sub-top">
              <span className="my-sub-kicker">我的订阅</span>
            </div>
            <div className="my-sub-loading">正在读取订阅状态…</div>
          </div>
        </div>
      );
    }

    if (sub.kind === "guest") {
      return (
        <div className="my-sub">
          <div className="my-sub-main">
            <div className="my-sub-top">
              <span className="my-sub-kicker">我的订阅</span>
              <span className="my-sub-badge">{sub.expired ? "登录已过期" : "未登录"}</span>
            </div>
            <div className="my-sub-title">{sub.expired ? "登录状态已过期" : "登录后查看我的订阅状态"}</div>
            <div className="my-sub-meta">
              {sub.expired
                ? "请在控制台重新登录，返回本页后会自动同步你的订阅状态与到期时间。"
                : "在控制台登录后，本页会自动显示你的订阅状态、到期时间与剩余天数。"}
            </div>
            <div className="my-sub-actions">
              <a href={CONSOLE_URL} className="btn sm solid">
                {sub.expired ? "前往控制台重新登录" : "前往控制台登录"}
              </a>
            </div>
          </div>
        </div>
      );
    }

    if (sub.kind === "error") {
      return (
        <div className="my-sub bad">
          <div className="my-sub-main">
            <div className="my-sub-top">
              <span className="my-sub-kicker">我的订阅</span>
              <span className="my-sub-badge bad">获取失败</span>
            </div>
            <div className="my-sub-title">订阅状态暂时无法获取</div>
            <div className="my-sub-meta">{sub.message}</div>
            <div className="my-sub-actions">
              <button type="button" className="btn sm" onClick={() => setReloadAt((n) => n + 1)}>
                重新获取
              </button>
            </div>
          </div>
        </div>
      );
    }

    const { ent, username } = sub;
    const plan = ent.subscription || null;
    const trial = ent.trial || {};
    const live = !!(ent.licensed && plan && (plan.permanent || Number(plan.daysLeft || 0) > 0));
    let cardCls = "";
    let badgeCls = "";
    let badge = "";
    let title = "";
    let meta = "";
    let note = "";
    let side: React.ReactNode = null;
    let sideMuted = false;

    if (ent.isStaff) {
      badgeCls = "info";
      badge = "管理员账号";
      title = "免订阅，全部功能可用";
      meta = "管理员与开发者账号自动拥有全部权限，无需开通订阅。";
      side = (<><b>∞</b><span>免订阅</span></>);
    } else if (ent.enforced === false) {
      badgeCls = "warn";
      badge = "订阅校验已关闭";
      title = "当前全部功能开放使用";
      meta = "作者已临时关闭订阅校验，所有账号都可以直接使用设备与刷机功能。";
      side = (<><b>—</b><span>无需订阅</span></>);
      sideMuted = true;
    } else if (live && plan) {
      const trialing = plan.status === "trialing";
      cardCls = " on";
      badgeCls = trialing ? "info" : "ok";
      badge = trialing ? "试用中" : "订阅有效";
      title = plan.planName || (trialing ? "免费试用" : "订阅");
      const srcSuffix = plan.source && plan.source !== "trial" ? ` · ${sourceLabel(plan.source)}` : "";
      if (plan.permanent) {
        meta = `永久有效${srcSuffix}`;
        side = (<><b>永久</b><span>有效期</span></>);
      } else {
        const days = Number(plan.daysLeft || 0);
        meta = `有效期至 ${formatDate(plan.periodEnd)}${srcSuffix}`;
        side = (<><b>{days}</b><span>剩余天数</span></>);
        if (days <= 7) note = "订阅即将到期，续费后到期时间会自动叠加。";
      }
    } else if (plan) {
      cardCls = " bad";
      badgeCls = "bad";
      badge = "已到期";
      title = "订阅已到期";
      meta = `${plan.planName ? `${plan.planName} · ` : ""}到期时间 ${formatDate(plan.periodEnd)}${
        plan.source && plan.source !== "trial" ? ` · ${sourceLabel(plan.source)}` : ""
      }`;
      note = ent.reason || "续费后即可恢复设备与刷机功能，剩余数据不受影响。";
      side = (<><b>0</b><span>剩余天数</span></>);
      sideMuted = true;
    } else {
      badge = "未开通";
      title = "还没有开通订阅";
      meta = ent.reason || "设备与刷机功能需要订阅后使用。";
      side = (<><b>0</b><span>剩余天数</span></>);
      sideMuted = true;
    }

    if (!ent.isStaff && ent.enforced !== false && trial.enabled && trial.eligible) {
      const trialTip = `每个账号可领取一次 ${Number(trial.days || 0)} 天免费试用，可在控制台「订阅」页领取。`;
      note = note ? `${note} ${trialTip}` : trialTip;
    }

    return (
      <div className={`my-sub${cardCls}`}>
        <div className="my-sub-main">
          <div className="my-sub-top">
            <span className="my-sub-kicker">我的订阅</span>
            <span className={`my-sub-badge${badgeCls ? ` ${badgeCls}` : ""}`}>{badge}</span>
            {username ? <span className="my-sub-user">账号 {username}</span> : null}
          </div>
          <div className="my-sub-title">{title}</div>
          {meta ? <div className="my-sub-meta">{meta}</div> : null}
          {note ? <div className="my-sub-note">{note}</div> : null}
        </div>
        {side ? <div className={`my-sub-side${sideMuted ? " muted" : ""}`}>{side}</div> : null}
      </div>
    );
  };

  return (
    <section id="plans" className="sec">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow"><i>06</i>订阅方案</span>
            <h2 className="h-section">订阅解锁全部功能</h2>
            <p className="lede">
              KunClient 采用订阅制：登录账号并开通订阅后，解锁全部设备与刷机功能。
              到期前续费会自动叠加时长，登录后可在本页直接查看当前订阅状态与到期时间。
            </p>
          </div>
        </Reveal>

        <Reveal delay={0.04}>
          {renderStatus()}
        </Reveal>

        <Reveal delay={0.06}>
          <div className="plans">
            {plans.map((p) => {
              const rec = p.code === "yearly" || p.badge === "推荐";
              return (
                <article className={`plan${rec ? " rec" : ""}`} key={p.code}>
                  <div className="plan-top">
                    <span className="plan-name">{p.name}</span>
                    {p.badge ? <span className="plan-badge">{p.badge}</span> : null}
                  </div>
                  <div className="plan-price">
                    <b><small>¥</small>{formatYuan(p.priceCents)}</b>
                    <span>/ {p.durationDays} 天</span>
                  </div>
                  <p className="plan-sub">
                    {rec ? `${p.durationDays} 天有效期，平均每月更划算` : `${p.durationDays} 天有效期，到期前可续费叠加`}
                  </p>
                  <ul className="plan-feats">
                    <li>解锁全部设备与刷机功能</li>
                    <li>控制台、客户端与官网账号互通</li>
                    <li>刷机记录与云端引导同步</li>
                    <li>支持爱发电开通 / 订单号认领 / 兑换码</li>
                  </ul>
                  <a href={p.afdianUrl} target="_blank" rel="noreferrer" className={`btn block${rec ? " solid" : ""}`}>
                    去爱发电开通
                  </a>
                </article>
              );
            })}
          </div>
        </Reveal>

        <Reveal delay={0.1}>
          <p className="plans-note">
            付款留言填写登录用户名或已绑定的爱发电昵称会自动到账；已付款未到账可在客户端「订阅」窗口填写订单号认领，也可使用兑换码开通。
            <a href={CONSOLE_URL}>前往控制台管理订阅</a>
          </p>
        </Reveal>
      </div>
    </section>
  );
}
