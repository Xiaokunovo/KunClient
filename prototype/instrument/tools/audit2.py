"""面板留白 / 死区 / 裁切 体检，并支持自定义窗口尺寸。"""
import json, os, re, subprocess, tempfile, uuid, sys

EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
ROOT = __import__("os").path.dirname(__import__("os").path.dirname(__import__("os").path.abspath(__file__)))
OUT = ROOT

JS = r"""
<script>
(function () {
  const R = { panels: [], dead: [], clip: [], rows: [], page: {} };
  const px = v => Math.round(v * 100) / 100;
  function path(el) {
    const bits = []; let e = el, n = 0;
    while (e && n < 3) {
      let s = e.tagName.toLowerCase();
      if (e.id) { s += '#' + e.id; bits.unshift(s); break; }
      if (e.className && typeof e.className === 'string') s += '.' + e.className.trim().split(/\s+/)[0];
      bits.unshift(s); e = e.parentElement; n++;
    }
    return bits.join('>');
  }
  const screen = document.querySelector('.screen.is-on');
  R.page.key = screen ? screen.dataset.key : '?';

  // 1. 面板：内容底部 vs 面板底部，找尾部空白
  screen.querySelectorAll('.panel').forEach(p => {
    const pr = p.getBoundingClientRect();
    if (pr.height === 0) return;
    const body = p.querySelector('.panel__body');
    if (!body) return;
    const br = body.getBoundingClientRect();
    let contentBottom = br.top;
    [...body.querySelectorAll('*')].forEach(el => {
      const r = el.getBoundingClientRect();
      if (r.height > 0 && r.bottom > contentBottom) contentBottom = r.bottom;
    });
    const gap = px(br.bottom - contentBottom);
    R.panels.push({ panel: path(p), h: px(pr.height), gap,
                    title: (p.querySelector('.panel__title') || {}).textContent || '' });
    if (gap > 80) R.dead.push({ panel: path(p), gap, h: px(pr.height),
                                title: (p.querySelector('.panel__title') || {}).textContent || '' });
  });

  // 2. 页面底部：pagebody 里最后一个可见块的底边
  const pb = screen.querySelector('.pagebody');
  if (pb) {
    const pbr = pb.getBoundingClientRect();
    let last = pb.firstElementChild;
    [...pb.children].forEach(c => { if (c.getBoundingClientRect().height > 0) last = c; });
    R.page.bodyH = px(pbr.height);
    R.page.lastBottom = px(last.getBoundingClientRect().bottom);
    R.page.tail = px(pbr.bottom - last.getBoundingClientRect().bottom);
    R.page.scrollH = pb.scrollHeight;
    R.page.clientH = pb.clientHeight;
    R.page.vScroll = pb.scrollHeight > pb.clientHeight + 1;
    R.page.hScroll = pb.scrollWidth > pb.clientWidth + 1;
  }

  // 3. 横向裁切：overflow hidden 容器里的子元素超出
  screen.querySelectorAll('*').forEach(el => {
    const cs = getComputedStyle(el);
    if (cs.overflowX !== 'hidden' && cs.overflow !== 'hidden') return;
    const er = el.getBoundingClientRect();
    if (er.width === 0) return;
    [...el.children].forEach(c => {
      const cr = c.getBoundingClientRect();
      if (cr.width === 0) return;
      const over = px(cr.right - er.right);
      if (over > 1) R.clip.push({ parent: path(el), child: path(c), over, childRight: px(cr.right), parentRight: px(er.right) });
    });
  });

  // 4. 关键行是否换行（portbar / actionbar / optbar）
  ['.portbar', '.actionbar', '.optbar', '.pagehead'].forEach(sel => {
    screen.querySelectorAll(sel).forEach(el => {
      const r = el.getBoundingClientRect();
      const kids = [...el.children].filter(c => c.getBoundingClientRect().height > 0);
      const tops = [...new Set(kids.map(c => Math.round(c.getBoundingClientRect().top / 4)))];
      R.rows.push({ sel, h: px(r.height), childRows: tops.length, n: kids.length });
    });
  });

  const pre = document.createElement('pre');
  pre.id = '__r'; pre.textContent = JSON.stringify(R);
  document.body.appendChild(pre);
})();
</script>
"""

def run(theme, screen, w, h, query_extra=""):
    html = open(os.path.join(ROOT, "index.html"), encoding="utf-8").read()
    html = html.replace("</body>", JS + "</body>")
    tmp = os.path.join(ROOT, "_audit2.html")
    open(tmp, "w", encoding="utf-8").write(html)
    url = f"file:///{tmp.replace(chr(92), '/')}?screen={screen}&theme={theme}&static=1{query_extra}"
    ud = os.path.join(tempfile.gettempdir(), "edge-b-" + uuid.uuid4().hex)
    p = subprocess.run([EDGE, "--headless=new", "--disable-gpu", "--no-first-run",
                        f"--user-data-dir={ud}", "--virtual-time-budget=4000",
                        f"--window-size={w},{h}", "--dump-dom", url],
                       capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)
    os.remove(tmp)
    m = re.search(r'<pre id="__r">(.*?)</pre>', p.stdout, re.S)
    if not m: return None
    t = (m.group(1).replace("&quot;", '"').replace("&amp;", "&")
         .replace("&lt;", "<").replace("&gt;", ">").replace("&#39;", "'"))
    return json.loads(t)

SCREENS = ["Workbench", "EdlFlash", "Y700Root", "Settings", "Y700Download", "CommandConsole", "About"]

if __name__ == "__main__":
    res = {}
    for sc in SCREENS:
        r = run("dark", sc, 1560, 1000)
        res[sc] = r
        if not r: continue
        print(f"\n### {sc}  尾部空白={r['page'].get('tail')}  纵向滚动={r['page'].get('vScroll')}  横向滚动={r['page'].get('hScroll')}")
        for d in r["dead"]:
            print(f"   死区 {d['gap']:6.0f}px  {d['title']:8s} {d['panel']}")
        for c in r["clip"]:
            print(f"   裁切 +{c['over']:.0f}px  {c['child']}  in {c['parent']}")
        for row in r["rows"]:
            if row["childRows"] > 1:
                print(f"   换行 {row['sel']} h={row['h']} rows={row['childRows']} n={row['n']}")
    json.dump(res, open(os.path.join(OUT, "audit2.json"), "w", encoding="utf-8"), ensure_ascii=False, indent=1)
