import { Reveal } from "./3d/Reveal";
import {
  STEPS, CONSOLE_URL, DOWNLOAD_CLOSED_TITLE, DOWNLOAD_CLOSED_DESC,
  type VersionInfo, type SiteInfo,
} from "@/lib/data";

interface DownloadProps {
  info: VersionInfo;
  site: SiteInfo;
}

/**
 * 下载安装（v6）。
 *
 * 左侧是三步流程 + 一条「遇到问题」，右侧是深色发布卡（全站仅有的两处深色之一，
 * 另一处是首屏作业台）。发布卡承担版本号、加入 QQ 群入口、更新日志与合规声明 ——
 * 所有与「拿包」有关的信息都在一张卡里，不用上下找。
 *
 * 🔴 2026-11-17 用户要求：官网不再直接提供安装包下载，全部下载入口指向
 *    QQ 群【Kun awa Client qwq】（群文件即最新安装包）。站点里不得再出现
 *    /assets/*.exe 或 Gitee mirror 直链。
 */
export function Download({ info, site }: DownloadProps) {
  const open = site.downloadEnabled !== false;
  // 唯一的「下载」落点：加入 QQ 群。
  const qqGroupUrl =
    "https://qun.qq.com/universal-share/share?ac=1&authKey=jxLMeVhuhf6AgmaNQRkXj8dS%2BJNqqjP4XQFIupUhIMYQ4ahE1gxV4lkBuusp1fPN&busi_data=eyJncm91cENvZGUiOiIxMTMxMjA4MDQwIiwidG9rZW4iOiJwZ1dUWmh3WVphT1U1MmNGSElUbXNTRVMrMTV6OTdFREgrUk5Ub3U0elBDTFhxOStrSlVQYTR6OG5XUjUwZFVXIiwidWluIjoiMTQ5NzI1NTc5OSJ9&data=tSM1aKaM9O-dAn_iGh8SqOIeltMPAiJR6PljbqJznlIrmlguX7F8YKsqf6IMY5tQ2HcyLYN9YoROwUJVt3SuBQ&svctype=4&tempid=h5_group_info";

  if (!open) {
    return (
      <section id="download" className="sec sec-soft">
        <div className="wrap">
          <Reveal>
            <div className="sec-head">
              <span className="eyebrow"><i>05</i>下载安装</span>
              <h2 className="sec-title">{DOWNLOAD_CLOSED_TITLE}</h2>
              <p className="sec-desc">{DOWNLOAD_CLOSED_DESC}</p>
            </div>
          </Reveal>
        </div>
      </section>
    );
  }

  return (
    <section id="download" className="sec sec-soft">
      <div className="wrap">
        <Reveal>
          <div className="sec-head">
            <span className="eyebrow"><i>05</i>下载安装</span>
            <h2 className="sec-title">三步开始使用</h2>
            <p className="sec-desc">
              安装包只在 QQ 群文件区分发；请始终下载最新版以获得完整功能与登录支持。
            </p>
          </div>
        </Reveal>

        <div className="dl">
          <Reveal delay={0.06}>
            <div className="steps">
              {STEPS.map((s, i) => (
                <div className="step" key={s.title}>
                  <span className="step-num">{i + 1}</span>
                  <div>
                    <h3>{s.title}</h3>
                    <p>
                      {s.desc}
                      {i === 1 && (
                        <> <a href={CONSOLE_URL}>前往控制台注册账号</a></>
                      )}
                    </p>
                  </div>
                </div>
              ))}
              <div className="step step-warn">
                <span className="step-num">!</span>
                <div>
                  <h3>遇到问题？</h3>
                  <p>
                    登录失败或提示版本过低，在本页重新下载最新版本即可；
                    使用中的疑问可在控制台反馈，或邮件联系站长。
                  </p>
                </div>
              </div>
            </div>
          </Reveal>

          <Reveal delay={0.12}>
            <div className="release">
              <div className="release-top">
                <div className="release-ver">
                  <b>v{info.version}</b>
                  {info.forceUpdate && <span>推荐更新</span>}
                </div>
                <div className="release-meta">
                  {info.buildDate ? `发布日期：${info.buildDate}` : "发布时间以服务器为准"}
                </div>
                <a href={qqGroupUrl} target="_blank" rel="noreferrer" className="btn btn-primary btn-block">
                  加入 QQ 群获取 · Kun awa Client qwq
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M17 8h1a4 4 0 1 1 0 8h-1M7 8H6a4 4 0 1 0 0 8h1M8 12h8" />
                  </svg>
                </a>
                <p className="release-alt">
                  安装包在 <strong>QQ 群文件</strong>里即随版本发布；加入后即可下载
                  （完整版含 platform-tools + scrcpy 投屏包与第三方许可证，双击即用）。
                </p>
                <p className="release-alt">
                  嫌体积大可下载 <strong>7z 压缩包</strong>，内容一致，解压即用；
                  遇到群文件过期请看群公告获取最新链接。
                </p>
                <p className="release-legal">
                  仅限对本人合法拥有、或已获得所有者明确授权的设备使用；
                  请勿用于来历不明、遗失或被盗的设备，或用于绕开设备的防盗与账号保护机制。
                </p>
              </div>

              <div className="release-body">
                <div className="log-title">更新内容</div>
                <pre className="log">{info.changelog?.trim() || "暂无更新说明。"}</pre>
              </div>
            </div>
          </Reveal>
        </div>
      </div>
    </section>
  );
}
