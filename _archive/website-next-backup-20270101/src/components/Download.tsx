import { Reveal } from "./3d/Reveal";
import {
  STEPS, CONSOLE_URL, QQ_GROUP_URL, DOWNLOAD_CLOSED_TITLE, DOWNLOAD_CLOSED_DESC,
  type VersionInfo, type SiteInfo,
} from "@/lib/data";

interface DownloadProps {
  info: VersionInfo;
  site: SiteInfo;
}

/**
 * 下载安装（apple.com 式）。
 *
 * Apple 的下载区是「左步骤 / 右版本卡」：
 *   · 左列步骤用 34px 圆圈数字 + 发丝线分隔，没有卡片外壳；
 *   · 右侧版本卡是白底 28px 圆角 + 极轻阴影，版本号 40px，
 *     按钮整宽实心蓝，更新日志在卡片下半部分用等宽字体铺开（浅灰底）。
 *
 * 🔴 下载入口统一收口到 QQ 群（群文件即最新安装包）。
 *    落点只从 lib/data.ts 的 QQ_GROUP_URL 取，站点里不得再出现
 *    /assets/*.exe 或 Gitee mirror 直链。
 */
export function Download({ info, site }: DownloadProps) {
  const open = site.downloadEnabled !== false;

  if (!open) {
    return (
      <section id="download" className="sec sec-soft">
        <div className="wrap">
          <Reveal>
            <div className="sec-head">
              <span className="eyebrow"><i>05</i>下载安装</span>
              <h2 className="h-section">{DOWNLOAD_CLOSED_TITLE}</h2>
              <p className="lede">{DOWNLOAD_CLOSED_DESC}</p>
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
            <h2 className="h-section">三步开始使用</h2>
            <p className="lede">
              安装包只在 QQ 群文件区分发；请始终下载最新版以获得完整功能与登录支持。
            </p>
          </div>
        </Reveal>

        <div className="dl">
          <Reveal delay={0.06}>
            <div className="steps">
              {STEPS.map((s, i) => (
                <div className="step" key={s.title}>
                  <span className="step-num">{String(i + 1).padStart(2, "0")}</span>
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
            <div className="release glass">
              <div className="release-top">
                <span className="release-seal" aria-hidden="true">新岁</span>
                <div className="release-ver">
                  <b>v{info.version}</b>
                  {info.forceUpdate && <span>推荐更新</span>}
                </div>
                <div className="release-meta">
                  {info.buildDate ? `发布日期：${info.buildDate}` : "发布时间以服务器为准"}
                </div>
                <a href={QQ_GROUP_URL} target="_blank" rel="noreferrer" className="btn solid block">
                  加入 QQ 群获取 · Kun awa Client qwq
                  <svg viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M17 8h1a4 4 0 1 1 0 8h-1M7 8H6a4 4 0 1 0 0 8h1M8 12h8" />
                  </svg>
                </a>
                <p className="release-alt">
                  安装包在 <strong>QQ 群文件</strong>里随版本发布；1.0.15 为单文件 exe（约 35.5 MB），
                  已内置 platform-tools + scrcpy 投屏包与第三方许可证，双击即用。
                  下载登录后，在控制台或客户端「订阅」窗口开通订阅即可解锁全部功能。
                </p>
                <p className="release-alt">
                  遇到群文件过期请看群公告里的最新链接；旧版 4.x 用户请直接加群下载 1.0.15 安装包。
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
