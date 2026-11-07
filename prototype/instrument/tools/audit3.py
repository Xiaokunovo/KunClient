"""针对性量：表头对齐、任务行右边缘、固件行列宽、进度轨道可见度、空面板。"""
import json, os, re, subprocess, tempfile, uuid

EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
ROOT = __import__("os").path.dirname(__import__("os").path.dirname(__import__("os").path.abspath(__file__)))

JS = r"""
<script>
(function () {
  const R = {};
  const px = v => Math.round(v * 100) / 100;
  const on = document.querySelector('.screen.is-on');

  // 表头 vs 单元格右边缘
  const ths = [...on.querySelectorAll('.parttable thead th')];
  const heads = ths.map(th => ({ t: th.textContent.trim(), right: px(th.getBoundingClientRect().right),
                                 left: px(th.getBoundingClientRect().left), align: getComputedStyle(th).textAlign }));
  const sizes = [...on.querySelectorAll('.parttable td.cellsize')].map(td => px(td.getBoundingClientRect().right));
  R.table = { heads, sizeRight: [...new Set(sizes)] };

  // 最近任务：时长列右边缘
  const durs = [...on.querySelectorAll('.taskrow__dur')].map(d => ({ t: d.textContent.trim(), right: px(d.getBoundingClientRect().right) }));
  R.tasks = durs;

  // 固件行：size/date/按钮 的右边缘
  const fw = [...on.querySelectorAll('.fwrow')].map(r => ({
    size: px(r.querySelector('.fwrow__size').getBoundingClientRect().right),
    date: px(r.querySelector('.fwrow__date').getBoundingClientRect().right),
    btn: px(r.querySelector('button').getBoundingClientRect().left)
  }));
  R.fw = fw.slice(0, 2);

  // 进度条轨道 vs 面板底的像素差（用 computed style 拿不到渲染色，这里报 token）
  const p = on.querySelector('.progress');
  if (p) {
    const cs = getComputedStyle(p);
    R.progress = { bg: cs.backgroundColor, h: px(p.getBoundingClientRect().height) };
  }
  const panel = on.querySelector('.progress') ? on.querySelector('.progress').closest('.panel') : null;
  if (panel) R.progressPanelBg = getComputedStyle(panel).backgroundColor;

  // 空面板：panel__body 内容高 vs 可用高
  R.empties = [];
  on.querySelectorAll('.panel').forEach(pn => {
    const body = pn.querySelector('.panel__body');
    if (!body) return;
    const br = body.getBoundingClientRect();
    if (br.height < 40) return;
    let cb = br.top;
    [...body.querySelectorAll('*')].forEach(el => {
      const r = el.getBoundingClientRect();
      if (r.height > 0 && r.bottom > cb) cb = r.bottom;
    });
    const gap = px(br.bottom - cb);
    if (gap > 60) R.empties.push({ title: (pn.querySelector('.panel__title')||{}).textContent || '', gap, bodyH: px(br.height) });
  });

  const pre = document.createElement('pre');
  pre.id = '__r'; pre.textContent = JSON.stringify(R);
  document.body.appendChild(pre);
})();
</script>
"""

def run(screen, theme="dark"):
    html = open(os.path.join(ROOT, "index.html"), encoding="utf-8").read().replace("</body>", JS + "</body>")
    tmp = os.path.join(ROOT, "_audit3.html")
    open(tmp, "w", encoding="utf-8").write(html)
    url = f"file:///{tmp.replace(chr(92), '/')}?screen={screen}&theme={theme}&static=1"
    ud = os.path.join(tempfile.gettempdir(), "edge-c-" + uuid.uuid4().hex)
    p = subprocess.run([EDGE, "--headless=new", "--disable-gpu", "--no-first-run",
                        f"--user-data-dir={ud}", "--virtual-time-budget=4000",
                        "--window-size=1560,1000", "--dump-dom", url],
                       capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)
    os.remove(tmp)
    m = re.search(r'<pre id="__r">(.*?)</pre>', p.stdout, re.S)
    if not m: return None
    t = (m.group(1).replace("&quot;", '"').replace("&amp;", "&")
         .replace("&lt;", "<").replace("&gt;", ">").replace("&#39;", "'"))
    return json.loads(t)

for sc in ("EdlFlash", "Workbench", "Y700Download"):
    r = run(sc)
    print("==", sc)
    print(json.dumps(r, ensure_ascii=False, indent=1))
