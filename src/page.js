// Shows what /api answers. The address holds the view and its time, so links and the back button work.

const MIN = 60, HOUR = 3600, DAY = 86400;
const RANGES = { "1h": HOUR, "3h": 3 * HOUR, "12h": 12 * HOUR, "24h": DAY, "3d": 3 * DAY, "7d": 7 * DAY, "30d": 30 * DAY, "1y": 365 * DAY };
const STEPS = [MIN, 5 * MIN, 10 * MIN, 15 * MIN, 30 * MIN, HOUR, 2 * HOUR, 3 * HOUR, 6 * HOUR, 12 * HOUR, DAY, 2 * DAY, 7 * DAY, 14 * DAY, 30 * DAY, 91 * DAY, 365 * DAY];
const COLOURS = ["#7e9cd8", "#ffa066", "#98bb6c", "#d27e99", "#e6c384", "#6fc3b2", "#a58fd0", "#c8c093", "#ff6b6b", "#a3d4f5"];
const [BLUE, ORANGE, GREEN, PINK, YELLOW, TEAL, VIOLET, SAND, RED] = COLOURS;
const LINE = "#363646", DIM = "#a6a28f", FG = "#dcd7ba", GREY = "#7a7a94";
/** Words whose colour should mean the same in every graph. */
const MEANING = {
  "2xx": GREEN, "3xx": BLUE, "4xx": YELLOW, "5xx": RED, hit: GREEN, miss: ORANGE, accepted: GREEN, failed: RED,
  CACHED: GREEN, RESOLVED: BLUE, BLOCKED: RED, errors: RED, warnings: YELLOW, other: GREY, lines: GREY,
  user: BLUE, system: ORANGE, irq: VIOLET, "waiting for the disk": RED, stolen: YELLOW, apps: BLUE, kernel: VIOLET, cache: TEAL, free: LINE,
};
const EVENT = { problem: ["▲", "bad", RED], deploy: ["◆", "", BLUE], boot: ["●", "warn", YELLOW] };

const by = id => document.getElementById(id);
const main = by("main"), tip = by("tip");
let state = null, events = [];
let time = { range: "24h" };
/** What is on the page now: its graphs, and its parts that change with every collection. */
let charts = [], live = [];
/** The moment the pointer or the arrow keys are on; every graph shows it. */
let cursor = null;
let pending = new AbortController(), timer = 0;

const h = (tag, props = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k.startsWith("on") || k === "value") e[k] = v;
    else if (v != null && v !== false) e.setAttribute(k, v === true ? "" : v);
  }
  e.append(...kids.flat(9).filter(x => x != null && x !== false));
  return e;
};
const part = (tag, props, fill) => {
  const e = h(tag, props);
  const f = () => {
    const at = e.contains(document.activeElement) && document.activeElement.getAttribute("href");
    e.replaceChildren(...[fill()].flat(9).filter(x => x != null && x !== false));
    if (at) e.querySelector('[href="' + CSS.escape(at) + '"]')?.focus();
  };
  live.push(f);
  return e;
};

const digits = v => (Math.abs(v) < 5e-4 ? "0" : Math.abs(v) >= 10_000 ? Math.round(v).toLocaleString("en") : String(+v.toPrecision(Math.abs(v) >= 1000 ? 4 : 3)));
const show = (v, unit = "") => {
  if (v == null || Number.isNaN(v)) return "–";
  if (unit[0] !== "B") return digits(v) + (unit[0] === "/" ? unit : unit && " " + unit);
  let i = 0;
  while (Math.abs(v) >= 1000 && i < 4) v /= 1024, i++;
  return digits(v) + " " + ["B", "KiB", "MiB", "GiB", "TiB"][i] + unit.slice(1);
};
const ago = s => (s < 90 ? Math.max(0, Math.round(s)) + " s" : s < 90 * MIN ? Math.round(s / MIN) + " min" : s < 2 * DAY ? Math.round(s / HOUR) + " h" : Math.round(s / DAY) + " days");
const format = o => { const f = new Intl.DateTimeFormat("en-GB", o); return t => f.format(t * 1000); };
const clock = format({ hour: "2-digit", minute: "2-digit" }), day = format({ day: "numeric", month: "short" });
const moment = format({ weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
const second = format({ day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit", second: "2-digit" });
const now = () => Date.now() / 1000;
const plain = unit => unit.replace(/\.service$/, "");
const hue = name => COLOURS[Math.max(0, state.hosts.findIndex(x => x.name === name)) % COLOURS.length];

// The address: #/view/thing?range=24h&more=…

const route = () => {
  const [path, query] = location.hash.replace(/^#\/?/, "").split("?");
  return { path: path.split("/").map(decodeURIComponent), q: new URLSearchParams(query) };
};
const link = (path, more = {}) => {
  const q = new URLSearchParams(time.range === "24h" ? {} : time);
  for (const [k, v] of Object.entries(more)) if (v) q.set(k, v);
  return "#/" + path + (q.size ? "?" + q : "");
};
const goTime = t => {
  const { path, q } = route();
  for (const k of ["range", "from", "to"]) q.delete(k);
  for (const [k, v] of Object.entries(t)) q.set(k, v);
  location.hash = "#/" + path.map(encodeURIComponent).join("/") + "?" + q;
};
const edges = () => (time.from ? [+time.from, +time.to] : [now() - (RANGES[time.range] ?? DAY), now()]);
/** Makes the time shown longer or shorter around a moment. */
const zoom = (factor, around) => {
  const [a, b] = edges(), half = Math.max(5 * MIN, (b - a) * factor) / 2;
  const to = Math.min(now(), (around ?? (a + b) / 2) + half);
  goTime({ from: Math.round(to - 2 * half), to: Math.round(to) });
};
const move = factor => {
  const [a, b] = edges(), to = Math.min(now(), b + (b - a) * factor);
  goTime({ from: Math.round(to - (b - a)), to: Math.round(to) });
};

const api = async (path, params = {}) => {
  const r = await fetch("/api/" + path + "?" + new URLSearchParams({ ...params, as: "json" }), { signal: pending.signal });
  if (!r.ok) throw new Error((await r.text()).trim());
  return r.json();
};

// Graphs. Two canvases lie on each other, so that following the pointer does not draw the lines again.

const sizes = new ResizeObserver(list => {
  for (const { target, contentRect: r } of list) {
    Object.assign(target.chart, { w: r.width, h: r.height });
    draw(target.chart);
  }
});

const sheet = (canvas, c) => {
  const r = devicePixelRatio, w = Math.round(c.w * r), ht = Math.round(c.h * r);
  if (canvas.width !== w || canvas.height !== ht) Object.assign(canvas, { width: w, height: ht });
  const g = canvas.getContext("2d");
  g.setTransform(r, 0, 0, r, 0, 0);
  g.clearRect(0, 0, c.w, c.h);
  g.font = parseFloat(getComputedStyle(document.documentElement).fontSize) * 0.78 + "px system-ui, sans-serif";
  g.textBaseline = "middle";
  return g;
};

/** lines: [{name, label, colour, down}]; stack; top: the scale reaches at least there; loose: it need not begin at 0. */
function chart(spec) {
  const c = { off: new Set(), w: 0, h: 0, ...spec, unit: spec.unit ?? "" };
  c.base = h("canvas", { "aria-hidden": "true" });
  c.over = h("canvas", { "aria-hidden": "true" });
  c.plot = h("div", {
    class: "plot", tabindex: 0, role: "slider", "aria-label": c.title + ": moment", "aria-valuenow": 0, "aria-valuetext": "now",
    onpointermove: e => {
      if (!c.x) return;
      cursor = under(c, e);
      if (c.drag) c.drag.to = cursor;
      paint();
      say(c, e);
    },
    onpointerleave: () => { if (!c.drag) leave(); },
    onpointerdown: e => {
      if (e.button || !c.x) return;
      c.drag = { px: e.clientX, from: under(c, e) };
      c.plot.setPointerCapture(e.pointerId);
    },
    onpointerup: e => {
      const d = c.drag;
      c.drag = null;
      if (d && Math.abs(e.clientX - d.px) > 8) goTime({ from: Math.round(Math.min(d.from, d.to)), to: Math.round(Math.max(d.from, d.to)) });
      else paint();
    },
    onpointercancel: () => { c.drag = null; leave(); },
    ondblclick: e => zoom(2, under(c, e)),
    onfocus: () => { if (c.plot.matches(":focus-visible")) { cursor = c.t1; paint(); } },
    onblur: leave,
    onkeydown: e => {
      const by = { ArrowLeft: -1, ArrowRight: 1, PageDown: -12, PageUp: 12, Home: -1e6, End: 1e6 }[e.key];
      if (by && c.data) cursor = Math.min(c.t1, Math.max(c.t0, (cursor ?? c.t1) + by * c.data.step));
      else if (e.key === "Escape") return leave();
      else if (e.key === "+" || e.key === "-") return zoom(e.key === "+" ? 0.5 : 2, cursor);
      else return;
      e.preventDefault();
      paint();
    },
  }, c.base, c.over);
  c.plot.chart = c;
  c.lines.forEach((l, i) => {
    l.colour ??= MEANING[l.label] ?? COLOURS[i % COLOURS.length];
    l.out = h("b");
    l.key = h("button", { type: "button", "aria-pressed": "true", title: "Show only this; with Ctrl or ⌘, hide or show it", onclick: e => pick(c, l, e.ctrlKey || e.metaKey) },
      h("i", { class: "key", style: "--c:" + l.colour }), l.label, l.out);
  });
  const names = c.lines.map(l => l.name).filter(Boolean).join(",");
  c.fig = h("figure", { class: "card chart" + (c.tall ? " tall" : "") },
    h("figcaption", {}, names && !c.tall ? h("a", { href: link("explore", { names, stack: c.stack && "1", title: c.title }), title: "This graph alone, with its numbers" }, c.title) : c.title),
    c.plot, h("ul", { class: "legend" }, c.lines.map(l => h("li", {}, l.key))));
  // The browser leaves out graphs that are far off the screen; they are drawn when it is about to show them.
  c.fig.addEventListener("contentvisibilityautostatechange", e => { c.skipped = e.skipped; draw(c); });
  sizes.observe(c.plot);
  charts.push(c);
  return c.fig;
}

/** A small graph without scale or words, next to a number that says the same. */
function spark(name, colour, top) {
  const c = { spark: true, lines: [{ name, colour }], off: new Set(), top, unit: "", w: 0, h: 0, base: h("canvas", { "aria-hidden": "true" }) };
  c.plot = h("div", { class: "spark" }, c.base);
  c.plot.chart = c;
  sizes.observe(c.plot);
  charts.push(c);
  return c.plot;
}

const pick = (c, line, one) => {
  const shown = c.lines.filter(l => !c.off.has(l));
  if (one) c.off.has(line) ? c.off.delete(line) : c.off.add(line);
  else c.off = new Set(shown.length === 1 && shown[0] === line ? [] : c.lines.filter(l => l !== line));
  for (const l of c.lines) l.key.setAttribute("aria-pressed", String(!c.off.has(l)));
  draw(c);
};

const under = (c, e) => c.t0 + ((e.clientX - c.plot.getBoundingClientRect().left - c.left) / (c.w - c.left - 6)) * (c.t1 - c.t0);
const index = c => {
  const i = Math.floor((cursor - c.data.from) / c.data.step);
  return cursor < c.t0 - 1 || cursor > c.t1 + 1 ? -1 : Math.min(c.data.n - 1, Math.max(0, i));
};
const middle = (c, i) => Math.min(c.t1, Math.max(c.t0, c.data.from + (i + 0.5) * c.data.step));

/** Round numbers between lo and hi, about as many as asked for. */
const ticks = (lo, hi, count, unit) => {
  const k = unit[0] === "B" ? 1024 ** Math.max(0, Math.floor(Math.log(hi - lo) / Math.log(1024))) : 1;
  const raw = (hi - lo) / count / k, p = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 2.5, 5, 10].find(m => m * p >= raw * 0.999) * p * k, out = [];
  for (let i = Math.ceil(lo / step); i * step <= hi; i++) out.push(i * step);
  return out;
};
const timeTicks = (c, room) => {
  const step = STEPS.find(s => (c.t1 - c.t0) / s <= room) ?? STEPS.at(-1), zone = new Date(c.t0 * 1000).getTimezoneOffset() * MIN, out = [];
  for (let t = Math.ceil((c.t0 - zone) / step) * step + zone; t <= c.t1; t += step) out.push([t, step >= DAY || clock(t) === "00:00" ? day(t) : clock(t)]);
  return out;
};

function draw(c) {
  if (!c.w || !c.h || !c.data || c.skipped) return;
  const g = sheet(c.base, c);
  if (c.paint) c.paint(c, g);
  else plot(c, g);
  if (c.over) point(c);
}

function timeAxis(c, g, bottom) {
  g.fillStyle = DIM;
  g.strokeStyle = LINE;
  g.lineWidth = 1;
  for (const [t, label] of timeTicks(c, Math.max(2, (c.w - c.left) / 72))) {
    const x = Math.round(c.x(t)) + 0.5, half = g.measureText(label).width / 2;
    g.globalAlpha = 0.5;
    g.beginPath(); g.moveTo(x, 4); g.lineTo(x, bottom); g.stroke();
    g.globalAlpha = 1;
    if (x - half > c.left - 12 && x + half < c.w) g.fillText(label, x - half, bottom + 10);
  }
}

function plot(c, g) {
  const { n, some } = c.data, lines = c.lines.filter(l => !c.off.has(l));
  const up = new Float64Array(n), down = new Float64Array(n);
  let hi = c.top ?? 0, lo = c.loose ? Infinity : 0, any = false;
  for (const l of lines) {
    const sum = l.down ? down : up, sign = l.down ? -1 : 1;
    l.a = []; l.b = [];
    for (let i = 0; i < n; i++) {
      const v = l.v[i] ?? (c.stack && some[i] ? 0 : null);
      l.a[i] = c.stack ? sum[i] : 0;
      l.b[i] = v == null ? null : c.stack ? (sum[i] += sign * v) : sign * v;
      if (v == null) continue;
      any = true;
      hi = Math.max(hi, l.b[i], c.peaks && !l.down ? l.max[i] ?? 0 : 0);
      lo = Math.min(lo, l.b[i]);
    }
  }
  if (!any) {
    if (!c.spark) { g.fillStyle = DIM; g.fillText("nothing recorded in this time", 8, c.h / 2); }
    c.x = null;
    return;
  }
  const least = c.loose ? 1 : { "%": 5, ms: 1, B: 1024, "B/s": 1024 }[c.unit] ?? 1;
  if (hi - lo < least) hi = lo + least;
  if (hi !== c.top) hi += (hi - lo) * 0.05;
  if (lo < 0 || c.loose) lo -= (hi - lo) * 0.05;
  const bottom = c.spark ? c.h - 1 : c.h - 18, marks = c.spark ? [] : ticks(lo, hi, Math.max(2, Math.floor(bottom / 34)), c.unit).map(v => [v, show(Math.abs(v), c.unit)]);
  c.left = c.spark ? 0 : Math.ceil(Math.max(...marks.map(m => g.measureText(m[1]).width))) + 7;
  c.x = t => c.left + ((t - c.t0) / (c.t1 - c.t0)) * (c.w - c.left - 6);
  c.y = v => bottom - ((v - lo) / (hi - lo)) * (bottom - 6);
  g.lineWidth = 1;
  for (const [v, label] of marks) {
    const y = Math.round(c.y(v)) + 0.5;
    g.strokeStyle = v === 0 && lo < 0 ? GREY : LINE;
    g.beginPath(); g.moveTo(c.left, y); g.lineTo(c.w - 6, y); g.stroke();
    g.fillStyle = DIM;
    g.fillText(label, c.left - 6 - g.measureText(label).width, Math.min(bottom - 2, Math.max(7, y)));
  }
  if (!c.spark) timeAxis(c, g, bottom);

  g.save();
  g.beginPath(); g.rect(c.left, 0, c.w - c.left - 5, bottom + 1); g.clip();
  g.lineJoin = "round";
  const zero = c.loose ? lo : 0, fill = c.stack ? 0.55 : lines.length === 1 || lines.some(l => l.down) ? 0.16 : 0;
  for (const l of lines) {
    const curve = (from, to, at) => { for (let i = from; i <= to; i++) g.lineTo(c.x(middle(c, i)), c.y(at(i))); };
    const back = (from, to, at) => { for (let i = to; i >= from; i--) g.lineTo(c.x(middle(c, i)), c.y(at(i))); };
    g.fillStyle = g.strokeStyle = l.colour;
    for (let i = 0; i < n; i++) {
      if (l.b[i] == null) continue;
      const from = i;
      while (i + 1 < n && l.b[i + 1] != null) i++;
      const base = j => (c.stack ? l.a[j] : zero);
      if (from === i) { g.fillRect(c.x(middle(c, i)) - 1, c.y(l.b[i]) - 1, 2, 2); continue; }
      if (fill) { g.globalAlpha = fill; g.beginPath(); curve(from, i, j => l.b[j]); back(from, i, base); g.fill(); }
      if (c.peaks && !c.stack && c.data.step > MIN) { g.globalAlpha = 0.18; g.beginPath(); curve(from, i, j => (l.down ? -1 : 1) * (l.max[j] ?? 0)); back(from, i, j => l.b[j]); g.fill(); }
      g.globalAlpha = 1;
      g.lineWidth = c.stack ? 1 : 1.5;
      g.beginPath();
      // In a stack, the edge of a layer too thin to see would hide the one below it.
      const thin = j => l.b[j] == null || Math.abs(c.y(l.a[j]) - c.y(l.b[j])) < 1;
      for (let j = from; j <= i; j++) c.stack && thin(j) && thin(j - 1) && thin(j + 1) ? g.moveTo(c.x(middle(c, j)), c.y(l.b[j])) : g.lineTo(c.x(middle(c, j)), c.y(l.b[j]));
      g.stroke();
    }
  }
  g.restore();
  if (!c.spark) for (const e of about(c)) {
    const x = c.x(Math.max(c.t0, e.from)), end = e.kind === "problem" ? c.x(Math.min(c.t1, e.to ?? c.t1)) : x;
    g.fillStyle = g.strokeStyle = EVENT[e.kind][2];
    g.fillRect(x - 1, 0, Math.max(2, end - x), 3);
    if (!c.about || e.kind === "problem") continue;
    g.globalAlpha = 0.6; g.setLineDash([2, 3]);
    g.beginPath(); g.moveTo(x, 3); g.lineTo(x, bottom); g.stroke();
    g.globalAlpha = 1; g.setLineDash([]);
  }
}

const about = c => events.filter(e => (!c.about || c.about.includes(e.host)) && e.from <= c.t1 && (e.to ?? (e.kind === "problem" ? c.t1 : e.from)) >= c.t0);
const near = (c, t, list = about(c)) => { const s = ((c.t1 - c.t0) / (c.w - c.left)) * 5; return list.filter(e => t >= e.from - s && t <= (e.to ?? (e.kind === "problem" ? c.t1 : e.from)) + s); };

/** The moment under the pointer, on one graph. */
function point(c) {
  const g = sheet(c.over, c), i = cursor == null || !c.x ? -1 : index(c);
  if (c.drag?.to && c.x) {
    g.fillStyle = "#e6c38433";
    g.fillRect(c.x(c.drag.from), 0, c.x(c.drag.to) - c.x(c.drag.from), c.h - 18);
  }
  if (i >= 0) {
    const x = c.x(c.paint ? cursor : middle(c, i));
    g.strokeStyle = FG;
    g.globalAlpha = 0.7;
    g.beginPath(); g.moveTo(x, 0); g.lineTo(x, c.h - 18); g.stroke();
    g.globalAlpha = 1;
    for (const l of c.lines) {
      if (c.off.has(l) || l.b?.[i] == null) continue;
      g.fillStyle = l.colour;
      g.beginPath(); g.arc(x, c.y(l.b[i]), 3, 0, 7); g.fill();
    }
  }
  for (const l of c.lines) l.out.textContent = show(i >= 0 ? l.v[i] : l.last, c.unit);
  if (document.activeElement === c.plot && i >= 0) {
    c.plot.setAttribute("aria-valuenow", Math.round(cursor));
    c.plot.setAttribute("aria-valuetext", moment(cursor) + ": " + c.lines.filter(l => !c.off.has(l)).map(l => l.label + " " + show(l.v[i], c.unit)).join(", "));
  }
}

let asked = 0;
const paint = () => { asked ||= requestAnimationFrame(() => { asked = 0; for (const c of charts) if (c.over && c.data && c.w && !c.skipped) point(c); }); };
const leave = () => { cursor = null; tip.hidden = true; paint(); };

function say(c, e) {
  const i = index(c);
  if (i < 0) return (tip.hidden = true);
  const rows = c.lines.filter(l => !c.off.has(l) && l.v?.[i] != null).sort((a, b) => (c.stack ? 0 : b.v[i] - a.v[i])).slice(0, 14);
  const found = near(c, cursor, c.under ? c.under(e) : undefined).slice(0, 6);
  tip.replaceChildren(h("b", {}, moment(c.paint ? cursor : middle(c, i))),
    h("table", {}, rows.map(l => h("tr", {}, h("th", {}, h("i", { class: "key", style: "--c:" + l.colour }), " " + l.label), h("td", {}, show(l.v[i], c.unit))))),
    ...found.map(x => h("div", {}, h("span", { class: EVENT[x.kind][1] }, EVENT[x.kind][0]), " ", x.host, " ", x.what, h("span", { class: "dim" }, x.kind === "problem" ? " for " + ago((x.to ?? now()) - x.from) : " " + clock(x.from)))));
  tip.hidden = false;
  const { width, height } = tip.getBoundingClientRect();
  const x = e.clientX + 16 + width > innerWidth ? e.clientX - width - 12 : e.clientX + 16;
  tip.style.translate = Math.max(4, x) + "px " + Math.max(4, Math.min(innerHeight - height - 6, e.clientY + 12)) + "px";
}

/** Gets the numbers of every graph on the page, in as few questions as the length of an address allows. */
async function fill(again) {
  const turn = pending.signal, [t0, t1] = edges(), names = [...new Set(charts.filter(c => !c.load).flatMap(c => c.lines.map(l => l.name)))];
  const points = Math.round(Math.min(1000, Math.max(150, ...charts.map(c => (c.spark ? 0 : c.plot.clientWidth / 2)))));
  const span = time.from ? { from: time.from, to: time.to } : { range: time.range };
  const asks = [];
  for (let i = 0; i < names.length; i += 150) asks.push(api("series", { names: names.slice(i, i + 150).join(","), points, max: 1, ...span }));
  const all = await Promise.all(asks), series = Object.assign({}, ...all.map(a => a.series));
  await Promise.all(charts.filter(c => !(again && c.heavy && t1 - t0 > DAY + MIN)).map(async c => {
    const d = c.load ? await c.load(t0, t1) : { from: all[0].from, step: all[0].step, series };
    if (turn.aborted) return;
    for (const l of c.lines) {
      const s = d.series[l.name];
      l.v = s?.avg ?? [];
      l.max = s?.max ?? l.v;
      l.last = l.v.slice(-3).findLast(v => v != null);
    }
    const n = Math.max(0, ...c.lines.map(l => l.v.length));
    c.data = { from: d.from, step: d.step, n, some: Array.from({ length: n }, (_, i) => c.lines.some(l => l.v[i] != null)) };
    Object.assign(c, { t0, t1 });
    if (!c.spark) for (const [k, v] of [["min", t0], ["max", t1], ["now", t1]]) c.plot.setAttribute("aria-value" + k, Math.round(v));
    draw(c);
  }));
}

// Pieces that several pages use.

const sign = ok => h("span", { class: ok ? "ok" : "bad" }, ok ? "✓" : "✗");
const isHost = name => state.hosts.some(x => x.name === name);
const home = name => (isHost(name) ? link("machine/" + encodeURIComponent(name)) : state.graphs.some(g => g.service === name) ? link("services/" + encodeURIComponent(name)) : link("services"));
const good = l => l.filter(c => c.ok).length + " of " + l.length;
const problems = (list, ...well) => (list.length
  ? list.toSorted((a, b) => a.since - b.since).map(p => h("li", {}, h("span", { class: "bad" }, "▲ "), h("a", { href: home(p.host) }, p.host), " " + p.what, h("span", { class: "dim" }, " for " + ago(state.now - p.since))))
  : h("li", {}, h("span", { class: "ok" }, "✓ All well"), h("span", { class: "dim" }, "  " + well.join(", "))));
const group = (title, key, unit, more) => chart({ title, unit, lines: state.hosts.map(x => ({ name: x.name + "." + key, label: x.name, colour: hue(x.name) })), ...more });
const graphsOf = s => state.graphs.filter(g => g.service === s).sort((a, b) => (a.room ?? 99) - (b.room ?? 99)).map(own);
const own = g => chart({ title: g.title, unit: g.unit ?? "", stack: g.stack, about: [g.service], lines: g.series.map(s => ({ name: g.service + "." + g.id + "." + s, label: s })) });
const table = (caption, heads, rows, more = {}) => h("div", { class: "table card " + (more.class ?? ""), tabindex: 0, role: "region", "aria-label": caption },
  h("table", { class: heads.length > 2 && "stack" }, h("caption", { class: more.quiet && "unseen" }, caption), h("thead", {}, h("tr", {}, heads.map(x => h("th", { scope: "col", class: x[1], "aria-sort": x[3] }, x[2] ? h("button", { type: "button", onclick: x[2] }, x[0]) : x[0])))),
    h("tbody", {}, rows.map(r => h("tr", { class: r.class }, r.cells.map((v, i) => (i ? h("td", { class: heads[i][1], "data-label": heads[i][0] }, v) : h("th", { scope: "row" }, v))))))));
const eventList = list => (list.length ? list.map(e => h("li", {}, h("time", { class: "dim" }, day(e.from) + " " + clock(e.from)), h("a", { href: home(e.host) }, e.host), h("span", {}, h("span", { class: EVENT[e.kind][1] }, EVENT[e.kind][0] + " "), e.what, e.kind === "problem" && h("span", { class: "dim" }, e.to ? " for " + ago(e.to - e.from) : " and it lasts")))) : h("li", { class: "dim" }, "nothing in this time"));

function card(name) {
  const x = () => state.hosts.find(s => s.name === name) ?? {}, c = hue(name);
  const row = (label, key, value, top) => [h("dt", {}, label), spark(name + "." + key, c, top), part("dd", {}, () => (x().up ? value(x()) : "–"))];
  return h("article", { class: "card host", style: "--c:" + c },
    part("div", { class: "head" }, () => [h("h2", {}, h("a", { href: link("machine/" + name) }, name)), x().note && h("small", { class: "dim", title: x().note }, x().note),
      x().up ? h("small", { class: "dim", style: "margin-inline-start:auto" }, x().reboot ? h("span", { class: "warn" }, "needs a reboot") : "up " + ago(x().uptime)) : h("small", { class: "bad" }, "▲ does not answer")]),
    h("dl", {}, row("CPU", "cpu", s => show(s.cpu, "%"), 20), row("Memory", "mem", s => h("span", { title: show(s.used, "B") + " of " + show(s.total, "B") }, show(s.mem, "%")), 100), row("Sent", "tx", s => show(s.tx, "B/s")),
      h("dt", {}, "Disk"), part("dd", {}, () => h("meter", { min: 0, max: 100, high: 85, optimum: 0, value: x().disk ?? 0, "aria-label": "fullest disk" })), part("dd", {}, () => show(x().disk, "%"))));
}

const checks = list => list.toSorted((a, b) => a.ok - b.ok).map(c => h("li", {}, sign(c.ok), h("a", { href: link("explore", { names: "check." + c.name, title: c.name }), title: c.url }, c.name), h("b", { class: c.ok ? "" : "bad" }, !c.ok ? c.note : c.domain_days ? digits(c.domain_days) + " days" : c.ms != null && show(c.ms, "ms"))));

// The pages.

const title = (text, ...more) => h("div", { class: "head" }, h("h1", {}, text), ...more);
const text = (path, params = {}) => h("a", { href: "/api/" + path + "?" + new URLSearchParams(Object.entries({ ...(time.range ? { range: time.range } : time), ...params }).filter(p => p[1])), target: "_blank" }, "as text");

const room = () => {
  main.className = "room";
  return [
    part("ul", { class: "problems card" }, () => problems(state.problems, state.hosts.length + " machines answer", good(state.checks) + " checks are good", good(state.watched) + " rules hold")),
    h("div", { class: "hosts" }, state.hosts.map(x => card(x.name))),
    h("div", { class: "charts" }, group("CPU", "cpu", "%"), group("Memory in use", "mem", "%"), group("Sent to the network", "tx", "B/s"),
      state.graphs.filter(g => g.room != null).sort((a, b) => a.room - b.room).map(own),
      group("Written to disk", "write", "B/s"), group("Time spent waiting for the disk", "waits.disk", "%"), group("Errors in the logs", "log.errors", "/min")),
    h("div", { class: "pair" }, h("section", { class: "card" }, h("h2", {}, "Reached from outside"), part("ul", { class: "checks" }, () => checks(state.checks))),
      h("section", { class: "card" }, h("h2", {}, h("a", { href: link("history") }, "What happened last")), part("ul", { class: "events" }, () => eventList(events.slice(0, 8))))),
  ];
};

const machines = () => [
  title("Machines", text("now")),
  part("div", {}, () => table("Machines", [["name"], ["CPU", "n"], ["load", "n"], ["memory", "n"], ["swap", "n"], ["fullest disk", "n"], ["received", "n"], ["sent", "n"], ["up", "n"], ["kernel"], ["system"]],
    state.hosts.map(x => ({ cells: [h("a", { href: link("machine/" + x.name) }, x.name), ...(x.up ? [show(x.cpu, "%"), show(x.load), show(x.used, "B") + " of " + show(x.total, "B"), show(x.swap, "B"), show(x.disk, "%"), show(x.rx, "B/s"), show(x.tx, "B/s"), ago(x.uptime), x.release, [x.system?.slice(0, 8), x.reboot && h("span", { class: "warn" }, " needs a reboot")]] : [h("span", { class: "bad" }, "▲ does not answer")])] })), { quiet: true })),
  h("div", { class: "charts" }, group("CPU", "cpu", "%"), group("Memory in use", "mem", "%"), group("Swap in use", "swap", "B"), group("Load", "load"), group("Received", "rx", "B/s"), group("Sent", "tx", "B/s"),
    group("Read from disk", "read", "B/s"), group("Written to disk", "write", "B/s"), group("Fullest disk", "disk", "%"),
    group("Waiting for the CPU", "waits.cpu", "%"), group("Waiting for memory", "waits.memory", "%"), group("Waiting for the disk", "waits.disk", "%"),
    group("Connections (TCP)", "tcp"), group("Errors in the logs", "log.errors", "/min"), group("Warnings in the logs", "log.warnings", "/min")),
];

const machine = async ([name]) => {
  const x = () => state.hosts.find(s => s.name === name) ?? {};
  if (!isHost(name)) throw new Error("No machine is called " + name + ".");
  const known = (await api("names", { names: name + ".*" })).map(n => n.name.slice(name.length + 1));
  const lines = (...pairs) => pairs.map(([key, label, more]) => ({ name: name + "." + key, label, ...more }));
  const each = (key, more) => known.filter(k => k.startsWith(key + ":")).map(k => ({ name: name + "." + k, label: k.slice(key.length + 1), ...more }));
  const one = (heading, unit, l, more) => l.length > 0 && chart({ title: heading, unit, lines: l, about: [name], ...more });
  const top = key => (x().units ?? []).filter(u => u[key]).sort((a, b) => b[key] - a[key]).slice(0, 9).map(u => ({ name: name + "/" + u.name + "." + key, label: plain(u.name) }));
  const wires = each("rx").map((l, i) => ({ ...l, colour: COLOURS[i] })), out = each("tx", { down: true }).map((l, i) => ({ ...l, label: l.label + " sent", colour: COLOURS[wires.findIndex(w => w.label === l.label)] }));
  /** What runs here: problems, checks and services carry their own names. */
  const here = n => n === name || state.on?.[n] === name;
  const mine = () => state.checks.filter(c => here(c.name));
  const broken = u => !/^(in|de)?activ|^re|^main/.test(u.state);
  let order = "mem";
  const units = part("div", {}, () => {
    const head = (label, key, cls) => [label, cls, () => { order = key; live.forEach(f => f()); }, order === key ? (key === "name" ? "ascending" : "descending") : null];
    const list = (x().units ?? []).toSorted((a, b) => broken(b) - broken(a) || (order === "name" ? a.name.localeCompare(b.name) : (b[order] ?? -1) - (a[order] ?? -1)));
    return table("Units", [head("unit", "name"), head("memory", "mem", "n"), head("CPU", "cpu", "n"), ["state"], head("started", "since", "n"), ["logs"]],
      list.map(u => ({ cells: [h("a", { href: link("explore", { names: name + "/" + u.name + ".*", title: plain(u.name) + " on " + name }) }, plain(u.name)), show(u.mem, "B"), show(u.cpu, "%"), broken(u) ? h("span", { class: "bad" }, "▲ " + u.state) : u.state, u.since ? ago(state.now - u.since) + " ago" : "", h("a", { href: link("logs", { host: name, unit: plain(u.name) }), "aria-label": "logs of " + plain(u.name) }, "logs")] })), { class: "short" });
  });
  return [
    part("div", { class: "head" }, () => [h("h1", {}, name), h("span", {}, x().note), x().up ? h("span", { class: "dim" }, [x().address, x().cores + " cores", show(x().total, "B") + " memory", "Linux " + x().release, "system " + x().system?.slice(0, 8), "up " + ago(x().uptime)].join(" · ")) : h("span", { class: "bad" }, "▲ does not answer: " + x().error),
      x().reboot && h("span", { class: "warn" }, "● needs a reboot for its new kernel"), h("a", { href: link("logs", { host: name }) }, "logs"), h("a", { href: link("history", { host: name }) }, "history")]),
    part("ul", { class: "problems card" }, () => problems(state.problems.filter(p => here(p.host)), ...(mine().length ? [good(mine()) + " checks of this machine are good"] : []))),
    h("div", { class: "charts" },
      one("CPU by kind of work", "%", lines(["cpu.user", "user"], ["cpu.system", "system"], ["cpu.irq", "irq"], ["cpu.iowait", "waiting for the disk"], ["cpu.steal", "stolen"]), { stack: true }),
      one("Memory", "B", lines(["ram.apps", "apps"], ["ram.kernel", "kernel"], ["ram.cache", "cache"], ["ram.free", "free"]), { stack: true, top: x().total }),
      one("Swap in use", "B", lines(["swap", "swap"])),
      one("Memory by unit", "B", top("mem"), { stack: true }),
      one("CPU by unit", "%", top("cpu"), { stack: true }),
      one("Work that waits (pressure)", "%", lines(["waits.cpu", "for the CPU"], ["waits.memory", "for memory"], ["waits.disk", "for the disk"])),
      one("Network: received above, sent below", "B/s", [...wires, ...out]),
      one("Disk: read above, written below", "B/s", lines(["read", "read"], ["write", "written", { down: true }])),
      one("Disk operations: reads above, writes below", "/s", lines(["reads", "reads"], ["writes", "writes", { down: true }])),
      one("Disk busy", "%", lines(["busy", "busy"])),
      one("File systems", "%", each("disk"), { top: 100 }),
      one("Load", "", lines(["load", "load"])),
      one("Connections", "", lines(["tcp", "TCP"], ["conntrack", "tracked by the firewall"])),
      one("Temperature", "°C", each("temp"), { loose: true }),
      known.includes("gpu") && one("GPU busy", "%", lines(["gpu", "busy"])),
      known.includes("vram") && one("GPU memory", "B", lines(["vram", "used"])),
      known.includes("watts") && one("GPU power", "W", lines(["watts", "drawn"])),
      one("Lines in the journal", "/min", lines(["log.errors", "errors"], ["log.warnings", "warnings"], ["log.lines", "other"]), { stack: true })),
    units,
    h("div", { class: "pair" },
      part("div", {}, () => table("File systems", [["mount"], ["used"], ["", "n"], ["free", "n"], ["size", "n"]], (x().disks ?? []).map(d => ({ cells: [d.mount, h("meter", { min: 0, max: 100, high: 85, optimum: 0, value: d.used, "aria-label": "used" }), show(d.used, "%"), show(d.free, "B"), show(d.size, "B")] })))),
      part("div", {}, () => x().timers?.length > 0 && table("Timers", [["timer"], ["last ran", "n"]], (x().timers ?? []).map(t => ({ cells: [t.name.replace(/\.timer$/, ""), t.last ? ago(state.now - t.last) + " ago" : "never"] }))))),
    h("div", { class: "pair" },
      x().drives?.length > 0 && part("div", {}, () => table("Drives", [["drive"], ["health"], ["worn", "n"], ["temperature", "n"]], (x().drives ?? []).map(d => ({ cells: [d.device, d.healthy ? h("span", { class: "ok" }, "✓ healthy") : h("span", { class: "bad" }, "▲ failing"), d.worn == null ? "" : show(d.worn, "%"), d.celsius == null ? "" : show(d.celsius, "°C")] })))),
      mine().length > 0 && h("section", { class: "card" }, h("h2", {}, "Checks of this machine"), part("ul", { class: "checks" }, () => checks(mine()))),
      h("section", { class: "card" }, h("h2", {}, "What happened"), part("ul", { class: "events" }, () => eventList(events.filter(e => here(e.host)).slice(0, 12))))),
  ];
};

const services = ([only]) => {
  const place = s => Math.min(...state.graphs.filter(g => g.service === s).map(g => g.room ?? 99));
  const names = [...new Set(state.graphs.map(g => g.service))].filter(s => !only || s === only).sort((a, b) => place(a) - place(b));
  return [
    only ? title(only, h("a", { href: link("services") }, "all services"), h("a", { href: link("history", { host: only }) }, "history")) : title("Services", h("span", { class: "chips" }, names.map(s => h("a", { href: link("services/" + s) }, s)))),
    !only && part("div", {}, () => table("Reached from outside", [["check"], ["state"], ["time", "n"], ["certificate or domain ends in", "n"], ["address"]], state.checks.map(c => ({ cells: [h("a", { href: link("explore", { names: "check." + c.name + ",check." + c.name + ".up", title: c.name }) }, c.name), [sign(c.ok), c.ok ? " good" : " " + c.note], c.ms == null ? "" : show(c.ms, "ms"), (c.domain_days ?? c.cert_days) == null ? "" : digits(c.domain_days ?? c.cert_days) + " days", h("span", { class: "dim" }, c.url)] })), { class: "short" })),
    ...names.map(s => h("section", { style: "display:grid;gap:.7rem" }, !only && h("h2", {}, h("a", { href: link("services/" + s) }, s)),
      part("div", {}, () => {
        const [good, broken] = [true, false].map(ok => state.watched.filter(w => w.service === s && w.ok === ok).map(w => w.rule));
        return [broken.map(b => h("p", {}, h("span", { class: "bad" }, "▲ "), b)), good.length > 0 && h("p", { class: "dim" }, sign(true), " None of these: " + good.join("; "))];
      }),
      h("div", { class: "charts" }, graphsOf(s)))),
    !only && h("div", { class: "charts" }, chart({ title: "Time to answer, seen from here", unit: "ms", lines: state.checks.map(c => ({ name: "check." + c.name, label: c.name })) })),
  ];
};

const dns = () => {
  const list = (caption, rows) => table(caption, [["name"], ["queries", "n"]], (rows ?? []).slice(0, 15).map(r => ({ cells: [r.name, digits(r.count)] })));
  return [
    title("DNS"),
    ...Object.keys(state.dns).map(name => part("section", { style: "display:grid;gap:.7rem" }, () => {
      const d = state.dns[name], s = d?.summary;
      return d ? [h("p", {}, h("b", {}, name + ": "), digits(s.queries) + " queries in 24 hours, " + digits(s.blocked) + " blocked (" + show((100 * s.blocked) / Math.max(1, s.queries), "%") + "), " + digits(s.cached) + " from the cache, " + s.avgResponseMs + " ms on average"),
        h("div", { class: "charts" }, list("Asked for most", d.topDomains), list("Blocked most", d.topBlockedDomains), list("Who asks", d.topClients))] : h("p", { class: "bad" }, "▲ " + name + " gives no statistics");
    })),
    h("div", { class: "charts" }, graphsOf("blocky")),
    Object.keys(state.dns).length === 0 && h("p", { class: "dim" }, "Which names are asked for and blocked most stands here once services.lookout.collector.blocky points to a Blocky with statistics.enable."),
  ];
};

const PRIORITY = ["errors", "errors", "errors", "errors", "warnings"];
/** Caddy and others log JSON; one readable line stands for it, and the rest unfolds. */
const brief = m => {
  if (m[0] !== "{") return m.length > 600 ? [m.slice(0, 600) + "…", m] : [m];
  try {
    const j = JSON.parse(m), r = j.request, all = JSON.stringify(j, null, 2);
    if (r?.uri) return [[j.status, r.method, r.host + r.uri, show(j.duration * 1000, "ms"), show(j.size, "B"), r.client_ip].join("  "), all];
    return [j.msg ? j.msg + "  " + Object.entries(j).filter(([k, v]) => !["msg", "ts", "level", "time"].includes(k) && typeof v !== "object").map(([k, v]) => k + "=" + v).join(" ") : m, all];
  } catch {
    return [m];
  }
};
const line = l => {
  const [first, more] = brief(l.message), kind = PRIORITY[l.prio];
  return h("tr", { class: kind === "errors" ? "bad" : kind && "warn" }, h("td", {}, second(l.time)), h("td", {}, h("a", { href: home(l.host) }, l.host)), h("td", {}, plain(l.unit), kind && h("span", { class: "unseen" }, " " + kind)),
    h("td", {}, more ? h("details", {}, h("summary", {}, first), h("pre", {}, more)) : first));
};

const logs = async (_, q) => {
  const pairs = ["q", "host", "unit", "prio"].map(k => [k, q.get(k) ?? ""]), wanted = Object.fromEntries(pairs.filter(p => p[1]));
  const span = () => (time.from ? { from: time.from, to: time.to } : { range: time.range });
  const [t0, t1] = edges(), step = [MIN, 5 * MIN, 10 * MIN, 30 * MIN, HOUR, 3 * HOUR, 6 * HOUR, DAY].find(s => (t1 - t0) / s <= 150) ?? DAY;
  const body = h("tbody"), note = h("p", { class: "dim", role: "status" }, "reading…"), chips = h("p", { class: "chips" });
  const option = (value, label, k) => h("option", { value, selected: q.get(k) === value }, label);
  const form = h("form", { class: "ask", role: "search", onsubmit: e => { e.preventDefault(); location.hash = link("logs", Object.fromEntries(new FormData(form))); } },
    h("input", { type: "search", name: "q", value: q.get("q") ?? "", placeholder: "words or a regular expression", "aria-label": "Text" }),
    h("select", { name: "host", "aria-label": "Machine" }, option("", "every machine", "host"), state.hosts.map(x => option(x.name, x.name, "host"))),
    h("input", { name: "unit", value: q.get("unit") ?? "", placeholder: "every unit", "aria-label": "Unit", list: "units", size: 18 }),
    h("datalist", { id: "units" }, [...new Set(state.hosts.flatMap(x => (x.units ?? []).map(u => plain(u.name))))].sort().map(u => h("option", { value: u }))),
    h("select", { name: "prio", "aria-label": "Priority" }, option("", "every priority", "prio"), option("warnings", "warnings and errors", "prio"), option("errors", "errors", "prio")),
    h("button", {}, "Search"), text("logs", wanted));
  let last = null;
  const read = async more => {
    const d = await api("logs", { ...wanted, ...span(), limit: 200, ...(more ? { from: t0, to: Math.ceil(last) } : {}) });
    if (!more) body.replaceChildren();
    body.append(...d.lines.map(line));
    last = d.lines.at(-1)?.time;
    older.hidden = d.lines.length < 200;
    note.textContent = body.childElementCount + " lines, newest first" + (d.lines.length ? "" : ": nothing fits in this time");
  };
  const older = h("button", { type: "button", hidden: true, onclick: () => read(true) }, "Older lines");
  const graph = chart({
    title: "Lines per " + ago(step).replace(/^1 /, "").replace(/^60 min/, "hour"), stack: true, heavy: true, lines: ["errors", "warnings", "other"].map(l => ({ name: l, label: l })),
    load: async () => {
      const d = await api("logs/count", { ...wanted, ...span(), by: step + "s,prio", limit: 10000 });
      const from = Math.floor(t0 / step) * step, n = Math.floor((t1 - from) / step) + 1, series = Object.fromEntries(["errors", "warnings", "other"].map(l => [l, { avg: Array(n).fill(0) }]));
      for (const { by: [t, p], count } of d.counts) { const i = Math.round((Date.parse(t) / 1000 - from) / step); if (i >= 0 && i < n) series[PRIORITY[p] ?? "other"].avg[i] += count; }
      return { from, step, series };
    },
  });
  const start = async () => {
    // Reading on is not interrupted: the list stays while a line is open, a text is marked, or the page is scrolled down.
    if (last && (body.querySelector("details[open]") || String(getSelection()) || scrollY > 300)) return;
    const [, units] = await Promise.all([read(false), q.get("unit") ? { counts: [] } : api("logs/count", { ...wanted, ...span(), by: "unit", limit: 14 })]);
    chips.replaceChildren(...units.counts.filter(u => u.by[0]).map(u => h("a", { href: link("logs", { ...wanted, unit: plain(u.by[0]) }) }, plain(u.by[0]) + " ", h("b", {}, digits(u.count)))));
  };
  later.push(start);
  return [title("Logs"), form, h("div", { class: "charts", style: "grid-template-columns:1fr" }, graph), chips, note, h("div", { class: "table card lines", tabindex: 0, role: "region", "aria-label": "Lines" }, h("table", {}, h("thead", {}, h("tr", {}, ["time", "machine", "unit", "message"].map(t => h("th", { scope: "col" }, t)))), body)), h("p", {}, older)];
};

const history = (_, q) => {
  const host = q.get("host") ?? "", kind = q.get("kind") ?? "";
  const list = () => events.filter(e => (!host || e.host === host) && (!kind || e.kind === kind));
  const rows = [...new Set([...state.hosts.map(x => x.name), ...events.map(e => e.host)])].filter(r => !host || r === host).filter(r => isHost(r) || list().some(e => e.host === r)).slice(0, 40);
  const high = () => (c.h - 18) / rows.length;
  const fig = chart({
    title: "Problems, deploys and boots", lines: [], load: (t0, t1) => ({ from: t0, step: (t1 - t0) / 1000, series: {} }), under: e => list().filter(x => x.host === rows[Math.floor((e.clientY - c.plot.getBoundingClientRect().top) / high())]),
    paint: (c, g) => {
      const bottom = c.h - 18, row = high();
      c.data.n = 1000;
      c.left = Math.ceil(Math.max(...rows.map(r => g.measureText(r).width))) + 8;
      c.x = t => c.left + ((t - c.t0) / (c.t1 - c.t0)) * (c.w - c.left - 6);
      timeAxis(c, g, bottom);
      rows.forEach((r, i) => {
        g.fillStyle = FG;
        g.fillText(r, 0, (i + 0.5) * row);
        g.fillStyle = LINE;
        g.fillRect(c.left, Math.round((i + 1) * row), c.w - c.left - 6, 1);
      });
      for (const e of list().toReversed()) {
        const i = rows.indexOf(e.host), x = c.x(Math.max(c.t0, e.from));
        if (i < 0 || e.from > c.t1) continue;
        g.fillStyle = EVENT[e.kind][2];
        if (e.kind === "problem") g.fillRect(x, i * row + row * 0.2, Math.max(3, c.x(Math.min(c.t1, e.to ?? c.t1)) - x), row * 0.6);
        else if (e.kind === "deploy") { g.beginPath(); g.moveTo(x, i * row + row * 0.25); g.lineTo(x + 4, (i + 0.5) * row); g.lineTo(x, (i + 0.75) * row); g.lineTo(x - 4, (i + 0.5) * row); g.fill(); }
        else { g.beginPath(); g.arc(x, (i + 0.5) * row, 4, 0, 7); g.fill(); }
      }
    },
  });
  const c = charts.at(-1);
  c.plot.style.flexBasis = c.plot.style.minBlockSize = rows.length * 1.5 + 1.5 + "rem";
  const choice = (label, params, on) => h("a", { href: link("history", params), "aria-current": on && "true" }, on ? h("b", {}, label) : label);
  return [
    title("History", text("history", { host, kind })),
    h("p", { class: "chips" }, choice("everything", { host }, !kind), choice("▲ problems", { host, kind: "problem" }, kind === "problem"), choice("◆ deploys", { host, kind: "deploy" }, kind === "deploy"), choice("● boots", { host, kind: "boot" }, kind === "boot"), host && choice("✕ " + host, { kind })),
    h("div", { class: "charts", style: "grid-template-columns:1fr" }, fig),
    part("div", {}, () => table("Events", [["began"], ["where"], ["what"], ["lasted", "n"]], list().slice(0, 400).map(e => ({ cells: [moment(e.from), h("a", { href: home(e.host) }, e.host), [h("span", { class: EVENT[e.kind][1] }, EVENT[e.kind][0] + " "), e.what], e.kind !== "problem" ? "" : e.to ? ago(e.to - e.from) : h("span", { class: "bad" }, "still open")] })), { quiet: true })),
  ];
};

const explore = async (_, q) => {
  const names = q.get("names") ?? "", stack = q.get("stack") === "1", all = await api("names");
  const form = h("form", { class: "ask", role: "search", onsubmit: e => { e.preventDefault(); location.hash = link("explore", Object.fromEntries(new FormData(form))); } },
    h("input", { type: "search", name: "names", value: names, list: "names", placeholder: "alda.cpu, *.mem, */garret*.mem", "aria-label": "Names of series, * for any text" }),
    h("datalist", { id: "names" }, all.map(n => h("option", { value: n.name }))),
    h("label", {}, h("input", { type: "checkbox", name: "stack", value: "1", checked: stack }), " on top of each other"), h("button", {}, "Show"),
    names && text("series", { names }));
  if (!names) {
    const like = l => h("p", { class: "chips" }, l.map(([label, names, stack]) => h("a", { href: link("explore", { names, title: label, stack }) }, label)));
    return [title("Explore"), form, h("p", {}, "Every number that is recorded, by its name. Some to begin with:"),
      like([["Memory of every unit", "*/*.mem", "1"], ["CPU of every unit", "*/*.cpu", "1"], ["Pressure everywhere", "*.waits.*"], ["Temperatures", "*.temp:*"], ["Response times", "check.*"], ["Journal lines", "*.log.*"], ["Web answers", "caddy.requests.*", "1"]]),
      table("Series", [["name"], ["unit"]], all.map(n => ({ cells: [h("a", { href: link("explore", { names: n.name }) }, n.name), n.unit] })), { class: "short" })];
  }
  const span = time.from ? { from: time.from, to: time.to } : { range: time.range };
  const { stats } = await api("stats", { names, sort: "avg", limit: 400, ...span });
  const order = Map.groupBy(stats, s => s.unit), colours = new Map();
  const figs = [...order].map(([unit, list]) => chart({
    title: (q.get("title") || names) + (list.length > 20 ? ": the 20 highest of " + list.length : ""), unit, stack, tall: true, peaks: true,
    lines: list.slice(0, 20).map((s, i) => { const label = s.name.split(".").slice(2).join("."); const colour = MEANING[label] ?? (isHost(s.name.split(".")[0]) && list.every((x, k) => x === s || x.name.split(".")[0] !== s.name.split(".")[0]) ? hue(s.name.split(".")[0]) : COLOURS[i % COLOURS.length]); colours.set(s.name, colour); return { name: s.name, label: plain(s.name.replace(/\.service\.(mem|cpu)$/, "")), colour }; }),
  }));
  return [title(q.get("title") || "Explore"), form, stats.length === 0 && h("p", {}, "Nothing is recorded under this name in this time."), h("div", { class: "charts", style: "grid-template-columns:1fr" }, figs),
    stats.length > 0 && table("Numbers", [["series"], ["last", "n"], ["least", "n"], ["average", "n"], ["95 of 100 are below", "n"], ["most", "n"], ["most at", "n"]], stats.map(s => ({ cells: [[h("i", { class: "key", style: "--c:" + (colours.get(s.name) ?? "transparent") }), " ", s.name], ...["last", "min", "avg", "p95", "max"].map(k => show(s[k], s.unit)), moment(s.max_at)] })), { class: "short", quiet: true })];
};

const VIEWS = { "": room, machines, machine, services, dns, logs, history, explore };
const PAGES = [["", "Overview"], ["machines", "Machines"], ["services", "Services"], ["dns", "DNS"], ["logs", "Logs"], ["history", "History"], ["explore", "Explore"]];
/** What a page does after it stands, and again after every collection. */
let later = [];

function header(page) {
  by("nav").replaceChildren(...PAGES.map(([p, label]) => h("a", { href: link(p), "aria-current": (p === page || (p === "machines" && page === "machine")) && "page" }, label)), h("a", { href: "/api", title: "For agents and scripts" }, "API"));
  const [a, b] = edges();
  by("when").replaceChildren(
    ...(time.from ? [h("span", {}, moment(a) + " – " + (b - a < DAY && day(a) === day(b) ? clock(b) : moment(b)))] : []),
    h("button", { type: "button", onclick: () => move(-0.5), "aria-label": "Earlier" }, "‹"),
    ...Object.keys(RANGES).map(r => h("button", { type: "button", "aria-pressed": String(time.range === r), onclick: () => goTime({ range: r }) }, r)),
    h("button", { type: "button", onclick: () => move(0.5), "aria-label": "Later", ...(time.from ? {} : { disabled: true }) }, "›"));
}

function status() {
  const n = state.problems.length, late = now() - state.now;
  by("state").replaceChildren(late > 4 * MIN ? h("span", { class: "bad" }, "▲ nothing collected since " + clock(state.now)) : n ? h("span", { class: "bad" }, "▲ " + n + (n > 1 ? " problems" : " problem")) : h("span", { class: "ok" }, "✓ all well"), h("span", { class: "dim" }, " at " + clock(state.now)));
  document.title = (n ? "(" + n + ") " : "") + (PAGES.find(p => p[0] === route().path[0])?.[1] ?? route().path[1] ?? "") + " · lookout";
  document.querySelector("link[rel=icon]").href = "/icon.svg" + (n ? "?bad=1" : "");
  // Installed as an app, the page has its icon in the Dock.
  navigator.setAppBadge?.(n).catch(() => {});
  tell();
}

// What Discord hears, the computer hears too, as long as the page is open somewhere.

const bell = by("bell");
const rings = () => globalThis.isSecureContext && globalThis.Notification?.permission === "granted" && localStorage.getItem("bell") === "on";
/** The problems that were old enough to tell at the last look. Before the first one nothing is news. */
let told = null;
const tell = () => {
  const before = told;
  told = new Map(state.problems.filter(p => state.now + 5 >= p.since + (state.after ?? 5 * MIN)).map(p => [p.key, p]));
  if (!before || !rings()) return;
  const say = (from, to, one, many) => {
    const list = [...from.values()].filter(p => !to.has(p.key));
    // With the same tag, a second window says nothing twice.
    if (list.length) new Notification(list.length > 1 ? list.length + " " + many : "1 " + one, { body: list.map(p => p.host + " " + p.what).join("\n"), tag: one + list.map(p => p.key) });
  };
  say(told, before, "problem", "problems");
  say(before, told, "problem is over", "problems are over");
};
const showBell = () => {
  // Phones have the constructor and refuse it.
  bell.hidden = !(globalThis.isSecureContext && globalThis.Notification && matchMedia("(hover: hover)").matches);
  bell.setAttribute("aria-pressed", String(rings()));
  bell.title = globalThis.Notification?.permission === "denied" ? "This browser blocks notifications from here" : "Says what Discord hears while this page is open, also behind other windows";
};
bell.onclick = async () => {
  const on = !rings() && (await Notification.requestPermission()) === "granted";
  localStorage.setItem("bell", on ? "on" : "off");
  showBell();
  schedule();
};
showBell();

const load = async () => {
  const [a, b] = edges();
  [state, events] = await Promise.all([api("now"), api("history", { from: Math.round(a), to: Math.round(b), limit: 2000 })]);
};
const failed = e => { if (e.name !== "AbortError") { console.error(e); main.replaceChildren(h("p", { class: "card", role: "alert" }, h("span", { class: "bad" }, "▲ "), e.message)); } };

async function render() {
  pending.abort();
  pending = new AbortController();
  const turn = pending.signal, { path: [page, ...rest], q } = route();
  time = q.get("from") ? { from: q.get("from"), to: q.get("to") || String(Math.round(now())) } : { range: q.get("range") in RANGES ? q.get("range") : "24h" };
  charts = []; live = []; later = []; cursor = null; tip.hidden = true;
  sizes.disconnect();
  header(page);
  try {
    await load();
    main.className = "";
    const nodes = await (VIEWS[page] ?? (() => { throw new Error("There is no page called " + page + "."); }))(rest, q);
    if (turn.aborted) return;
    main.replaceChildren(...nodes.flat().filter(Boolean));
    live.forEach(f => f());
    status();
    await Promise.all([fill(), ...later.map(f => f())]);
  } catch (e) {
    failed(e);
  }
  schedule();
}

async function refresh() {
  try {
    if (document.hidden) {
      state = await api("now");
      status();
      return schedule();
    }
    await load();
    live.forEach(f => f());
    status();
    if (time.range) await Promise.all([fill(true), ...(RANGES[time.range] <= DAY ? later.map(f => f()) : [])]);
  } catch (e) {
    if (e.name !== "AbortError") {
      by("state").replaceChildren(h("span", { class: "bad" }, "▲ lookout does not answer"));
      document.title = "(?) lookout";
    }
  }
  schedule();
}

function schedule() {
  clearTimeout(timer);
  // Collections begin at the fifth second of a minute.
  if (!document.hidden || rings()) timer = setTimeout(refresh, MIN * 1000 - ((Date.now() - 12_000) % (MIN * 1000)));
}

document.addEventListener("visibilitychange", () => { if (!document.hidden && state) refresh(); else schedule(); });
addEventListener("hashchange", () => { scrollTo(0, 0); main.focus({ preventScroll: true }); render(); });
by("skip").onclick = () => main.focus();
by("full").onclick = () => (document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen());
document.addEventListener("fullscreenchange", () => { by("full").textContent = document.fullscreenElement ? "Leave full screen" : "Full screen"; });
render();
