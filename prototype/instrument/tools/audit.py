"""在原型里注入测量脚本，用 Edge --dump-dom 取回几何数据，做像素级细节体检。"""
import json, os, re, subprocess, sys, tempfile, uuid

EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
ROOT = __import__("os").path.dirname(__import__("os").path.dirname(__import__("os").path.abspath(__file__)))
OUT = ROOT

AUDIT_JS = r"""
<script>
(function () {
  const R = { kv: [], overflow: [], clipped: [], sizes: {}, rows: [], notes: [] };
  const px = v => Math.round(v * 100) / 100;

  function path(el) {
    const bits = [];
    let e = el, n = 0;
    while (e && n < 4) {
      let s = e.tagName.toLowerCase();
      if (e.id) { s += '#' + e.id; bits.unshift(s); break; }
      if (e.className && typeof e.className === 'string') {
        s += '.' + e.className.trim().split(/\s+/).slice(0, 2).join('.');
      }
      bits.unshift(s); e = e.parentElement; n++;
    }
    return bits.join('>');
  }

  // 1. kv 对齐：同一容器内，数值列左边界是否一致
  const groups = new Map();
  document.querySelectorAll('.kv').forEach(kv => {
    const k = kv.querySelector('.kv__k'), v = kv.querySelector('.kv__v');
    if (!k || !v) return;
    const kr = k.getBoundingClientRect(), vr = v.getBoundingClientRect();
    if (kr.width === 0) return;                       // 隐藏页跳过
    const key = path(kv.parentElement) + '|' + Math.round(kr.top / 200);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push({
      parent: path(kv.parentElement),
      k: px(kr.left), v: px(vr.left), kw: px(kr.width), vw: px(vr.width),
      kText: k.textContent.trim(), vText: v.textContent.trim()
    });
  });
  groups.forEach((arr, key) => {
    if (arr.length < 2) return;
    const vs = [...new Set(arr.map(a => Math.round(a.v)))];
    const ks = [...new Set(arr.map(a => Math.round(a.k)))];
    if (vs.length > 1 || ks.length > 1) {
      R.kv.push({ key, valuesLeft: vs, labelsLeft: ks, sample: arr.slice(0, 6) });
    }
  });

  // 2. 横向溢出 / 文本被截断
  document.querySelectorAll('*').forEach(el => {
    if (el.closest('.screen') === null) return;
    const cs = getComputedStyle(el);
    if (cs.display === 'none' || cs.visibility === 'hidden') return;
    if (el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 0) {
      R.overflow.push({ el: path(el), sw: el.scrollWidth, cw: el.clientWidth,
                        ow: cs.overflowX, text: (el.textContent || '').trim().slice(0, 40) });
    }
  });

  // 3. 同一行内控件高度是否一致
  const rowSels = ['.actionbar', '.optbar', '.pagehead__actions', '.titlebar__right',
                   '.portbar', '.tabletools', '.pathrow', '.oprow', '.row'];
  rowSels.forEach(sel => {
    document.querySelectorAll(sel).forEach(row => {
      const kids = [...row.children].filter(c => {
        const r = c.getBoundingClientRect();
        return r.width > 0 && r.height > 0;
      });
      const hs = kids.map(c => Math.round(c.getBoundingClientRect().height));
      const uniq = [...new Set(hs)];
      if (uniq.length > 1 && kids.length > 1) {
        R.rows.push({ row: path(row), heights: hs,
                      tags: kids.map(c => path(c)) });
      }
    });
  });

  // 4. 表格数字列右边界
  document.querySelectorAll('.parttable').forEach(tb => {
    const cells = [...tb.querySelectorAll('td.cellsize')];
    const rights = [...new Set(cells.map(c => Math.round(c.getBoundingClientRect().right)))];
    if (rights.length > 1) R.notes.push({ type: 'cellsize-right', rights });
    const nameCells = [...tb.querySelectorAll('.cellname')];
    const lefts = [...new Set(nameCells.map(c => Math.round(c.getBoundingClientRect().left)))];
    if (lefts.length > 1) R.notes.push({ type: 'cellname-left', lefts });
    const fileCells = [...tb.querySelectorAll('.cellfile')];
    const flefts = [...new Set(fileCells.map(c => Math.round(c.getBoundingClientRect().left)))];
    if (flefts.length > 1) R.notes.push({ type: 'cellfile-left', flefts });
  });

  // 5. 复选框 vs 文字基线（check 控件内部）
  document.querySelectorAll('.check').forEach(c => {
    const box = c.querySelector('.check__box');
    if (!box) return;
    const br = box.getBoundingClientRect();
    if (br.width === 0) return;
    const range = document.createRange();
    const tn = [...c.childNodes].find(n => n.nodeType === 3 && n.textContent.trim());
    if (!tn) return;
    range.selectNodeContents(tn);
    const tr = range.getBoundingClientRect();
    const delta = px((br.top + br.height / 2) - (tr.top + tr.height / 2));
    if (Math.abs(delta) > 1.2) {
      R.notes.push({ type: 'check-vs-text', delta, text: tn.textContent.trim(), boxH: px(br.height), textH: px(tr.height) });
    }
  });

  // 6. 徽标 vs 面板标题 中心对齐
  document.querySelectorAll('.panel__head').forEach(h => {
    const t = h.querySelector('.panel__title');
    const b = h.querySelector('.badge');
    if (!t || !b) return;
    const tr = t.getBoundingClientRect(), br = b.getBoundingClientRect();
    if (tr.height === 0) return;
    const d = px((br.top + br.height / 2) - (tr.top + tr.height / 2));
    if (Math.abs(d) > 1.2) R.notes.push({ type: 'badge-center', delta: d, title: t.textContent.trim() });
  });

  // 7. 面板底部对齐（左右两栏）
  ['.workbench', '.edl__grid', '.root', '.settings', '.dl', '.about__grid'].forEach(sel => {
    document.querySelectorAll(sel).forEach(g => {
      const cols = [...g.children];
      const bottoms = cols.map(c => Math.round(c.getBoundingClientRect().bottom));
      if (new Set(bottoms).size > 1) R.notes.push({ type: 'col-bottom', sel, bottoms });
    });
  });

  // 8. 字号清单
  const fonts = {};
  document.querySelectorAll('.screen *').forEach(el => {
    const cs = getComputedStyle(el);
    if (cs.display === 'none') return;
    const k = cs.fontSize + ' / ' + cs.fontWeight + ' / ' + cs.lineHeight;
    fonts[k] = (fonts[k] || 0) + 1;
  });
  R.sizes = fonts;

  // 9. 面板内边距一致性
  const pads = {};
  document.querySelectorAll('.panel__body').forEach(p => {
    const cs = getComputedStyle(p);
    const k = cs.padding;
    pads[k] = (pads[k] || 0) + 1;
  });
  R.pads = pads;

  const pre = document.createElement('pre');
  pre.id = '__report';
  pre.textContent = JSON.stringify(R);
  document.body.appendChild(pre);
})();
</script>
"""


def run(theme, screen):
    html = open(os.path.join(ROOT, "index.html"), encoding="utf-8").read()
    html = html.replace("</body>", AUDIT_JS + "</body>")
    tmp = os.path.join(ROOT, "_audit.html")
    with open(tmp, "w", encoding="utf-8") as f:
        f.write(html)
    url = f"file:///{tmp.replace(chr(92), '/')}?screen={screen}&theme={theme}&static=1"
    ud = os.path.join(tempfile.gettempdir(), "edge-a-" + uuid.uuid4().hex)
    out = subprocess.run(
        [EDGE, "--headless=new", "--disable-gpu", "--no-first-run",
         f"--user-data-dir={ud}", "--virtual-time-budget=4000",
         "--window-size=1560,1000", "--dump-dom", url],
        capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)
    dom = out.stdout
    m = re.search(r'<pre id="__report">(.*?)</pre>', dom, re.S)
    os.remove(tmp)
    if not m:
        return None
    txt = m.group(1)
    txt = (txt.replace("&quot;", '"').replace("&amp;", "&")
              .replace("&lt;", "<").replace("&gt;", ">").replace("&#39;", "'"))
    return json.loads(txt)


SCREENS = ["Workbench", "EdlFlash", "Y700Root", "Settings", "Y700Download", "CommandConsole", "About"]

if __name__ == "__main__":
    allrep = {}
    for theme in ("dark", "light"):
        for sc in SCREENS:
            r = run(theme, sc)
            allrep[f"{theme}/{sc}"] = r
            if r is None:
                print(f"MISS {theme}/{sc}")
                continue
            n_kv = len(r["kv"]); n_of = len(r["overflow"]); n_row = len(r["rows"]); n_note = len(r["notes"])
            print(f"{theme}/{sc}: kv错位={n_kv} 溢出={n_of} 行高不一={n_row} 其他={n_note}")
    with open(os.path.join(OUT, "audit.json"), "w", encoding="utf-8") as f:
        json.dump(allrep, f, ensure_ascii=False, indent=1)
    print("saved audit.json")
