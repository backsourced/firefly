// Firefly's UI library in the browser: the `__ui_*` protocol (docs/ui-protocol.md) implemented
// against the DOM. `firefly build --target wasm` embeds this file in the generated glue when a
// program uses the UI library; the runtime's GUI builtins (rt-c/ui.c) are Wasm imports from
// module "firefly_ui", provided by `fireflyUi(host, options)`.
//
// Model: every frame runs the Firefly view closure (export `ff_call_closure0`), which calls the
// builtins; they record a tree of widget records (rows/columns, widgets, canvases with their
// drawing commands) and answer from the pending input (clicks, new values, keys). After a frame
// settles (re-run while it reported an interaction, at most 4 times) the tree is reconciled
// into the DOM: elements are keyed by widget identity (label + occurrence, `OK#2`), so focus,
// caret and scroll survive; rows/columns are flex boxes; widgets are native controls; canvases
// are <canvas> 2D contexts redrawn from the recorded commands.
//
// `__ui_run` cannot block a browser tab, so in a page it registers the app and returns: frames
// then run from DOM events and requestAnimationFrame (while the view calls request_redraw).
// Scripted runs (`ui_script(...)`, FIREFLY_UI_SCRIPT) and runs without a DOM (Node), or with
// FIREFLY_UI_HEADLESS / FIREFLY_UI_SNAPSHOT set, are headless: frames run synchronously and
// `__ui_run` returns, as on the desktop. Script steps act on widgets semantically (no pixel
// geometry; `clickat:x,y` is not supported; FIREFLY_UI_SNAPSHOT writes no PNG).
//
// host: { exports(), u8(), dv(), readString(ptr), newString(str), env, fail(msg), report(err), flush() }
// options: { root: Element (default #ui-root or document.body) }

export function fireflyUi(host, options = {}) {
  const hasDom = typeof document !== "undefined" && !!document.createElement;
  let dark = false;
  let app = null; // the running app
  let scriptNext = null;

  // ---------------------------------------------------------------- memory helpers
  const str = (p) => host.readString(p >>> 0);
  function list(p) {
    p >>>= 0;
    if (!p) return [];
    const d = host.dv();
    const n = Number(d.getBigInt64(p, true));
    const data = Number(d.getBigInt64(p + 16, true));
    const out = [];
    for (let i = 0; i < n; i++) out.push(Number(d.getBigInt64(data + 8 * i, true)));
    return out;
  }
  function f64s(p) {
    p >>>= 0;
    if (!p) return [];
    const d = host.dv();
    const n = Number(d.getBigInt64(p, true));
    const out = new Array(n);
    for (let i = 0; i < n; i++) out[i] = d.getFloat64(p + 8 + 8 * i, true);
    return out;
  }
  const color = (c) => "#" + ((c >>> 0) & 0xffffff).toString(16).padStart(6, "0");
  const cur = () => {
    if (!app || !app.frame) host.fail("UI functions can only be used inside the view of ui_app()");
    return app.frame;
  };

  // ---------------------------------------------------------------- frames
  function newApp(title, w, h, view, script) {
    return {
      title, w, h, view, script,
      headless: script !== null,
      frameNo: 0,
      t0: typeof performance !== "undefined" ? performance.now() : Date.now(),
      time: 0,
      close: false,
      frame: null,
      prev: [],
      interacted: false,
      redraw: false,
      // pending input
      clicks: new Set(),
      values: new Map(),
      keys: [],
      focus: null,
      caret: new Map(),
      open: null, // open dropdown (scripted runs)
      hover: null, // id of the canvas under the pointer
      mouse: new Map(), // canvas id -> [x, y]
      down: new Set(),
      // DOM
      el: null,
      els: new Map(),
      scheduled: false,
    };
  }

  function begin() {
    const root = { kind: "column", id: "", children: [] };
    app.frame = { root, stack: [root], counts: new Map(), records: [], canvases: [] };
    app.interacted = false;
    app.redraw = false;
  }
  function ident(base) {
    const f = cur();
    const n = (f.counts.get(base) || 0) + 1;
    f.counts.set(base, n);
    return n === 1 ? base : `${base}#${n}`;
  }
  function add(rec) {
    const f = cur();
    f.stack[f.stack.length - 1].children.push(rec);
    f.records.push(rec);
    return rec;
  }
  function end() {
    const f = app.frame;
    // keys no text field consumed: Tab moves the focus, Escape clears it
    if (!app.keysTaken && app.keys.length) {
      const i = app.keys.findIndex((k) => k === "Tab" || k === "Escape");
      if (i >= 0) {
        if (app.keys[i] === "Tab") focusNext(f);
        else app.focus = null;
        app.keys = app.keys.slice(i + 1);
      } else app.keys = [];
    }
    app.keysTaken = false;
    if (app.tabbed) {
      focusNext(f);
      app.tabbed = false;
    }
    app.clicks.clear();
    app.prev = f.records;
    app.lastTree = f.root;
    app.frame = null;
    app.frameNo++;
  }
  function focusNext(f) {
    const fields = f.records.filter((r) => r.kind === "text_input");
    if (!fields.length) return;
    const i = fields.findIndex((r) => r.id === app.focus);
    app.focus = fields[(i + 1) % fields.length].id;
    app.caret.set(app.focus, Infinity);
    app.interacted = true;
  }
  function runFrame() {
    begin();
    try {
      host.exports().ff_call_closure0(app.view);
    } finally {
      if (app && app.frame) end();
    }
  }
  function frameAt() {
    app.time = app.headless ? app.frameNo / 60 : ((typeof performance !== "undefined" ? performance.now() : Date.now()) - app.t0) / 1000;
    runFrame();
  }
  function settle() {
    let reruns = 0;
    for (;;) {
      const keys = app.keys.length > 0 && !app.close;
      const more = app.interacted && !app.close;
      if (keys || (more && reruns < 4)) {
        if (!keys) reruns++;
        runFrame();
      } else break;
    }
  }

  // ---------------------------------------------------------------- scripted runs
  function find(name) {
    const r = app.prev.find((w) => w.id === name) || app.prev.find((w) => w.label === name);
    if (!r) {
      const names = app.prev.filter((w) => w.label !== undefined && w.kind !== "canvas").map((w) => `'${w.label}'`);
      host.fail(`ui script: no widget '${name}' (widgets: ${names.join(", ")})`);
    }
    return r;
  }
  function clickRec(r) {
    app.hover = r.kind === "canvas" ? r.id : null;
    frameAt(); // move
    settle();
    // press: text fields take focus, anything else removes it
    if (r.kind === "text_input") {
      if (app.focus !== r.id) app.interacted = true;
      app.focus = r.id;
      app.caret.set(r.id, Infinity);
      app.pressFocus = true;
    } else app.focus = null;
    if (r.kind === "slider") app.values.set(r.id, { frac: r.pendingFrac });
    frameAt();
    settle();
    // release: buttons, checkboxes, radio items, select headers and options act on click
    if (r.kind === "slider") app.values.delete(r.id);
    else if (r.kind !== "text_input" && r.kind !== "canvas") app.clicks.add(r.id);
    frameAt();
    settle();
  }
  const KEYS = { backspace: "Backspace", delete: "Delete", left: "Left", right: "Right", home: "Home", end: "End", enter: "Enter", tab: "Tab", escape: "Escape", space: " " };
  function parseKey(k) {
    if ([...k].length === 1) return k;
    const n = KEYS[k.toLowerCase()];
    if (!n) host.fail(`ui script: cannot understand key '${k}'`);
    return n;
  }
  function sendKeys(keys) {
    app.keys = keys;
    frameAt();
    settle();
  }
  function step(s) {
    const i = s.indexOf(":");
    const cmd = (i < 0 ? s : s.slice(0, i)).trim();
    const arg = i < 0 ? "" : s.slice(i + 1);
    const bad = () => host.fail(`ui script: cannot understand step '${s}'`);
    const pair = () => {
      const j = arg.indexOf("=");
      if (j < 0) bad();
      return [arg.slice(0, j), arg.slice(j + 1)];
    };
    switch (cmd) {
      case "click":
        clickRec(find(arg));
        break;
      case "type": {
        const [id, txt] = pair();
        clickRec(find(id));
        sendKeys(["End", ...txt]);
        break;
      }
      case "key":
        sendKeys(arg.split(",").map((k) => parseKey(k.trim())));
        break;
      case "select": {
        const [id, opt] = pair();
        const r = find(id);
        clickRec(r);
        const o = app.prev.find((w) => w.kind === "option" && w.label === opt && w.id.startsWith(r.id + "/"));
        if (!o) host.fail(`ui script: '${id}' has no option '${opt}'`);
        clickRec(o);
        break;
      }
      case "slide": {
        const [id, f] = pair();
        const v = Number(f.trim());
        if (!Number.isFinite(v)) bad();
        const r = find(id);
        r.pendingFrac = Math.min(1, Math.max(0, v));
        clickRec(r);
        break;
      }
      case "move": {
        const xy = arg.split(",");
        if (xy.length === 2 && xy.every((t) => t.trim() !== "" && Number.isFinite(Number(t)))) host.fail("ui script: move:x,y needs pixel geometry, which the browser backend does not model; name a widget");
        const r = find(arg);
        app.hover = r.kind === "canvas" ? r.id : null;
        if (r.kind === "canvas") app.mouse.set(r.id, [r.w / 2, r.h / 2]);
        frameAt();
        settle();
        break;
      }
      case "clickat":
        host.fail("ui script: clickat:x,y is not supported by the browser backend; use click:<widget>");
        break;
      case "frames":
      case "wait": {
        const n = arg.trim() === "" ? 1 : Number(arg.trim());
        if (!Number.isInteger(n)) bad();
        for (let k = 0; k < n && !app.close; k++) {
          frameAt();
          settle();
        }
        break;
      }
      case "dark":
        dark = true;
        break;
      case "light":
        dark = false;
        break;
      case "":
        break;
      default:
        bad();
    }
  }
  function runHeadless() {
    frameAt();
    settle();
    for (const s of (app.script || "").split(";").map((t) => t.trim()).filter(Boolean)) {
      if (app.close) break;
      step(s);
    }
    const extra = Number(host.env.FIREFLY_UI_FRAMES || 1) || 1;
    for (let k = 0; k < extra && !app.close; k++) {
      frameAt();
      settle();
    }
  }

  // ---------------------------------------------------------------- DOM
  const CSS = `
.ffui{color-scheme:light;box-sizing:border-box;padding:14px;overflow:auto;font:15px/1.35 system-ui,-apple-system,"Segoe UI",sans-serif;background:#f7f8fa;color:#1d2230;border:1px solid #d7dbe2;border-radius:8px}
.ffui.dark{color-scheme:dark;background:#1e2024;color:#e4e6eb;border-color:#3a3d44}
.ffui .ffcol{display:flex;flex-direction:column;gap:8px;align-items:flex-start}
.ffui .ffrow{display:flex;flex-direction:row;gap:8px;align-items:center}
.ffui .ffh{font-size:22px;font-weight:650;margin:0;white-space:pre-line}
.ffui .fft{white-space:pre-line}
.ffui .ffrow>.fft{line-height:30px}
.ffui button,.ffui select,.ffui input[type=text]{font:inherit;height:30px;box-sizing:border-box;border-radius:6px;border:1px solid #c5cad3;background:#fff;color:inherit;padding:0 12px}
.ffui input[type=text]{width:220px;padding:0 8px}
.ffui button{background:#2563eb;border-color:#2563eb;color:#fff;cursor:pointer}
.ffui button:hover{background:#1d4ed8}
.ffui.dark button{background:#3b82f6;border-color:#3b82f6}
.ffui.dark select,.ffui.dark input[type=text]{background:#2a2d33;border-color:#4a4e57}
.ffui label{display:flex;align-items:center;gap:8px;min-height:30px}
.ffui .ffslider input{width:200px}
.ffui .ffslider .ffval{min-width:3.5em;font-variant-numeric:tabular-nums;opacity:.8}
.ffui progress{width:240px;height:10px}
.ffui hr{align-self:stretch;border:0;border-top:1px solid #d7dbe2;margin:4px 0;width:100%}
.ffui.dark hr{border-top-color:#3a3d44}
.ffui .ffvsep{width:1px;height:30px;background:#d7dbe2}
.ffui canvas{display:block;border-radius:4px}
.ffui .ffradio{display:flex;flex-direction:column;gap:2px}
.ffui-error{color:#d33;white-space:pre-wrap;font:13px ui-monospace,monospace}`;
  function ensureCss() {
    if (document.getElementById("ffui-css")) return;
    const s = document.createElement("style");
    s.id = "ffui-css";
    s.textContent = CSS;
    document.head.appendChild(s);
  }
  function interact() {
    // an input event: run frames now, then paint
    if (!app || app.headless || app.running) return;
    runInteractive();
  }
  function runInteractive() {
    if (!app || app.close) return finish();
    app.running = true;
    try {
      frameAt();
      settle();
    } catch (e) {
      app.running = false;
      host.report(e);
      return finish(e);
    }
    app.running = false;
    if (app.close) return finish();
    render();
    if (app.redraw && !app.scheduled) {
      app.scheduled = true;
      requestAnimationFrame(() => {
        if (!app) return;
        app.scheduled = false;
        runInteractive();
      });
    }
  }
  function finish(err) {
    if (!app) return;
    const a = app;
    app = null;
    host.exports().ff_unpin(a.view);
    if (a.el) {
      if (err) {
        const p = document.createElement("div");
        p.className = "ffui-error";
        p.textContent = String((err && err.message) || err);
        a.el.replaceChildren(p);
      } else a.el.remove();
    }
    host.flush();
  }

  function make(rec, a) {
    let el;
    const id = rec.id;
    switch (rec.kind) {
      case "column":
      case "row":
        el = document.createElement("div");
        el.className = rec.kind === "row" ? "ffrow" : "ffcol";
        break;
      case "heading":
        el = document.createElement("h2");
        el.className = "ffh";
        break;
      case "text":
        el = document.createElement("div");
        el.className = "fft";
        break;
      case "button":
        el = document.createElement("button");
        el.type = "button";
        el.addEventListener("click", () => {
          a.clicks.add(id);
          interact();
        });
        break;
      case "checkbox": {
        el = document.createElement("label");
        const i = document.createElement("input");
        i.type = "checkbox";
        el.append(i, document.createElement("span"));
        i.addEventListener("change", () => {
          a.clicks.add(id);
          interact();
        });
        break;
      }
      case "slider": {
        el = document.createElement("label");
        el.className = "ffslider";
        const name = document.createElement("span");
        const i = document.createElement("input");
        i.type = "range";
        i.min = "0";
        i.max = "1000";
        i.step = "1";
        const v = document.createElement("span");
        v.className = "ffval";
        el.append(name, i, v);
        i.addEventListener("input", () => {
          a.values.set(id, { frac: Number(i.value) / 1000 });
          interact();
        });
        break;
      }
      case "text_input":
        el = document.createElement("input");
        el.type = "text";
        el.addEventListener("input", () => {
          a.values.set(id, el.value);
          interact();
        });
        break;
      case "select":
        el = document.createElement("select");
        el.addEventListener("change", () => {
          a.values.set(id, el.selectedIndex - (el.dataset.placeholder === "1" ? 1 : 0));
          interact();
        });
        break;
      case "radio":
        el = document.createElement("div");
        el.className = "ffradio";
        break;
      case "progress":
        el = document.createElement("progress");
        el.max = 1;
        break;
      case "separator":
        el = document.createElement(rec.inRow ? "div" : "hr");
        if (rec.inRow) el.className = "ffvsep";
        break;
      case "spacer":
        el = document.createElement("div");
        break;
      case "canvas": {
        el = document.createElement("canvas");
        const pos = (e) => {
          const r = el.getBoundingClientRect();
          return [((e.clientX - r.left) * el.width) / r.width, ((e.clientY - r.top) * el.height) / r.height];
        };
        el.addEventListener("pointermove", (e) => {
          a.hover = id;
          a.mouse.set(id, pos(e));
          interact();
        });
        el.addEventListener("pointerleave", () => {
          a.hover = null;
          a.down.delete(id);
          interact();
        });
        el.addEventListener("pointerdown", (e) => {
          if (e.button !== 0) return;
          a.down.add(id);
          a.mouse.set(id, pos(e));
          interact();
        });
        el.addEventListener("pointerup", () => {
          a.down.delete(id);
          interact();
        });
        break;
      }
    }
    return el;
  }
  function update(el, rec) {
    switch (rec.kind) {
      case "heading":
      case "text":
        if (el.textContent !== rec.text) el.textContent = rec.text;
        break;
      case "button":
        if (el.textContent !== rec.label) el.textContent = rec.label;
        break;
      case "checkbox":
        el.firstChild.checked = rec.value;
        if (el.lastChild.textContent !== rec.label) el.lastChild.textContent = rec.label;
        break;
      case "slider": {
        const [name, i, v] = el.children;
        if (name.textContent !== rec.label) name.textContent = rec.label;
        const f = rec.hi === rec.lo ? 0 : (rec.value - rec.lo) / (rec.hi - rec.lo);
        if (document.activeElement !== i || !app.values.has(rec.id)) i.value = String(Math.round(Math.min(1, Math.max(0, f)) * 1000));
        v.textContent = rec.value.toFixed(2);
        break;
      }
      case "text_input":
        el.placeholder = rec.label;
        if (el.value !== rec.value) el.value = rec.value;
        break;
      case "select": {
        const want = (rec.selected < 0 || rec.selected >= rec.options.length ? "1" : "0") + "\u0000" + rec.label + "\u0000" + rec.options.join("\u0000");
        if (el.dataset.key !== want) {
          el.dataset.key = want;
          el.replaceChildren();
          const ph = want[0] === "1";
          el.dataset.placeholder = ph ? "1" : "0";
          if (ph) {
            const o = document.createElement("option");
            o.textContent = rec.label;
            o.disabled = true;
            el.appendChild(o);
          }
          for (const t of rec.options) {
            const o = document.createElement("option");
            o.textContent = t;
            el.appendChild(o);
          }
        }
        el.selectedIndex = rec.selected < 0 || rec.selected >= rec.options.length ? 0 : rec.selected + (el.dataset.placeholder === "1" ? 1 : 0);
        break;
      }
      case "radio": {
        const want = rec.options.join("\u0000");
        if (el.dataset.key !== want) {
          el.dataset.key = want;
          el.replaceChildren();
          rec.options.forEach((t, k) => {
            const l = document.createElement("label");
            const i = document.createElement("input");
            i.type = "radio";
            i.name = "ffr-" + rec.id;
            i.addEventListener("change", () => {
              app.values.set(rec.id, k);
              interact();
            });
            const s = document.createElement("span");
            s.textContent = t;
            l.append(i, s);
            el.appendChild(l);
          });
        }
        [...el.querySelectorAll("input")].forEach((i, k) => (i.checked = k === rec.selected));
        break;
      }
      case "progress":
        el.value = rec.value;
        break;
      case "spacer":
        el.style.width = rec.inRow ? rec.px + "px" : "1px";
        el.style.height = rec.inRow ? "1px" : rec.px + "px";
        break;
      case "canvas": {
        if (el.width !== rec.w) el.width = rec.w;
        if (el.height !== rec.h) el.height = rec.h;
        el.style.width = rec.w + "px";
        el.style.height = rec.h + "px";
        const g = el.getContext("2d");
        g.clearRect(0, 0, rec.w, rec.h);
        for (const op of rec.ops) paint(g, op, rec);
        break;
      }
    }
  }
  function paint(g, op, rec) {
    const [k] = op;
    g.save();
    g.lineCap = "round";
    g.lineJoin = "round";
    switch (k) {
      case "clear":
        g.fillStyle = op[1];
        g.fillRect(0, 0, rec.w, rec.h);
        break;
      case "line":
        g.strokeStyle = op[5];
        g.lineWidth = 1.5;
        g.beginPath();
        g.moveTo(op[1], op[2]);
        g.lineTo(op[3], op[4]);
        g.stroke();
        break;
      case "rect":
        g.strokeStyle = op[5];
        g.lineWidth = 1;
        g.strokeRect(op[1] + 0.5, op[2] + 0.5, op[3] - 1, op[4] - 1);
        break;
      case "fill_rect":
        g.fillStyle = op[5];
        g.fillRect(op[1], op[2], op[3], op[4]);
        break;
      case "circle":
        g.strokeStyle = op[4];
        g.lineWidth = 1.5;
        g.beginPath();
        g.arc(op[1], op[2], Math.max(0, op[3]), 0, 2 * Math.PI);
        g.stroke();
        break;
      case "fill_circle":
        g.fillStyle = op[4];
        g.beginPath();
        g.arc(op[1], op[2], Math.max(0, op[3]), 0, 2 * Math.PI);
        g.fill();
        break;
      case "text":
        g.fillStyle = op[4];
        g.font = '13px system-ui, -apple-system, "Segoe UI", sans-serif';
        g.textBaseline = "top";
        g.fillText(op[3], op[1], op[2]);
        break;
      case "polyline": {
        const [, xs, ys, c] = op;
        const n = Math.min(xs.length, ys.length);
        if (n < 2) break;
        g.strokeStyle = c;
        g.lineWidth = 1.8;
        g.beginPath();
        g.moveTo(xs[0], ys[0]);
        for (let i = 1; i < n; i++) g.lineTo(xs[i], ys[i]);
        g.stroke();
        break;
      }
    }
    g.restore();
  }
  function render() {
    if (!app || !app.el || !app.lastTree) return;
    const a = app;
    a.el.classList.toggle("dark", dark);
    const seen = new Set();
    const place = (parent, rec, idx) => {
      const key = rec.kind + ":" + rec.id;
      seen.add(key);
      let el = a.els.get(key);
      if (!el) {
        el = make(rec, a);
        a.els.set(key, el);
      }
      update(el, rec);
      if (parent.children[idx] !== el) parent.insertBefore(el, parent.children[idx] || null);
      if (rec.children) {
        rec.children.forEach((c, k) => place(el, c, k));
        while (el.children.length > rec.children.length) el.lastChild.remove();
      }
    };
    a.lastTree.children.forEach((c, k) => place(a.body, c, k));
    while (a.body.children.length > a.lastTree.children.length) a.body.lastChild.remove();
    for (const [k, el] of a.els) if (!seen.has(k)) {
      el.remove();
      a.els.delete(k);
    }
  }

  // ---------------------------------------------------------------- the builtins
  const groupKind = () => {
    const f = cur();
    return f.stack[f.stack.length - 1].kind;
  };
  const autoId = (kind) => ident("\u0001" + kind);
  const canvasOf = (cv) => {
    const f = cur();
    const c = f.canvases[cv];
    if (!c) host.fail(`invalid canvas handle ${cv} (canvas handles are valid only in the frame that created them)`);
    return c;
  };

  // the host calls this after a `fetch` callback ran (it may have changed the app's state)
  host.redraw = () => interact();

  return {
    run(title, w, h, view) {
      if (app) host.fail("ui_app() cannot be called while another ui_app() is running");
      const env = host.env || {};
      let script = scriptNext;
      scriptNext = null;
      if (script === null && env.FIREFLY_UI_SCRIPT) script = env.FIREFLY_UI_SCRIPT;
      const headless = script !== null || !!env.FIREFLY_UI_SNAPSHOT || (env.FIREFLY_UI_HEADLESS && env.FIREFLY_UI_HEADLESS !== "0") || !hasDom || options.headless;
      app = newApp(str(title), Math.min(16384, Math.max(1, w)), Math.min(16384, Math.max(1, h)), view, headless ? script || "" : null);
      app.headless = headless;
      if (headless) {
        try {
          runHeadless();
        } finally {
          const a = app;
          app = null;
          if (a) host.exports().ff_unpin(a.view);
        }
        return;
      }
      // in a page: register, paint the first frame and return (frames continue from events)
      ensureCss();
      const root = options.root || document.getElementById("ui-root") || document.body;
      const el = document.createElement("div");
      el.className = "ffui";
      el.style.width = app.w + "px";
      el.style.height = app.h + "px";
      el.setAttribute("role", "application");
      el.setAttribute("aria-label", app.title);
      const body = document.createElement("div");
      body.className = "ffcol";
      el.appendChild(body);
      root.appendChild(el);
      app.el = el;
      app.body = body;
      if (app.title) document.title = app.title;
      runInteractive();
    },
    script(s) {
      scriptNext = str(s);
    },
    heading(s) {
      add({ kind: "heading", id: autoId("h"), text: str(s) });
    },
    text(s) {
      add({ kind: "text", id: autoId("t"), text: str(s) });
    },
    button(l) {
      const label = str(l);
      const id = ident(label);
      const clicked = app.clicks.delete(id);
      if (clicked) app.interacted = true;
      add({ kind: "button", id, label });
      return clicked ? 1 : 0;
    },
    checkbox(l, v) {
      const label = str(l);
      const id = ident(label);
      let value = v !== 0;
      if (app.clicks.delete(id)) {
        value = !value;
        app.interacted = true;
      }
      add({ kind: "checkbox", id, label, value });
      return value ? 1 : 0;
    },
    slider(l, v, lo, hi) {
      const label = str(l);
      const id = ident(label);
      let value = v;
      const p = app.values.get(id);
      if (p !== undefined) {
        if (!app.headless) app.values.delete(id);
        value = lo + p.frac * (hi - lo);
        if (value !== v) app.interacted = true;
      }
      add({ kind: "slider", id, label, value, lo, hi });
      return value;
    },
    text_input(i, vp) {
      const label = str(i);
      const id = ident(label);
      const old = str(vp);
      let value = old;
      if (app.values.has(id)) {
        value = app.values.get(id);
        app.values.delete(id);
      } else if (app.focus === id && app.keys.length) {
        app.keysTaken = true;
        const chars = [...value];
        let c = Math.min(app.caret.get(id) ?? chars.length, chars.length);
        let k = 0;
        for (; k < app.keys.length; k++) {
          const key = app.keys[k];
          if (key === "Tab" || key === "Escape") break;
          if (key === "Backspace") {
            if (c > 0) chars.splice(--c, 1);
          } else if (key === "Delete") chars.splice(c, 1);
          else if (key === "Left") c = Math.max(0, c - 1);
          else if (key === "Right") c = Math.min(chars.length, c + 1);
          else if (key === "Home") c = 0;
          else if (key === "End") c = chars.length;
          else if (key === "Enter") {
          } else chars.splice(c++, 0, key);
        }
        if (k < app.keys.length) {
          if (app.keys[k] === "Tab") app.tabbed = true;
          else app.focus = null;
          app.keys = app.keys.slice(k + 1);
        } else app.keys = [];
        app.caret.set(id, c);
        value = chars.join("");
      }
      if (app.pressFocus && app.focus === id) {
        app.pressFocus = false;
        app.interacted = true;
      }
      add({ kind: "text_input", id, label, value });
      if (value === old) return vp;
      app.interacted = true;
      return host.newString(value);
    },
    select(i, lp, sel) {
      const label = str(i);
      const id = ident(label);
      const options = list(lp).map(str);
      let selected = sel;
      if (app.values.has(id)) {
        selected = app.values.get(id);
        app.values.delete(id);
        if (selected !== sel) app.interacted = true;
      }
      if (app.clicks.delete(id)) {
        app.open = app.open === id ? null : id;
        app.interacted = true;
      }
      add({ kind: "select", id, label, options, selected });
      if (app.open === id) {
        options.forEach((t, k) => {
          const oid = `${id}/${t}`;
          if (app.clicks.delete(oid)) {
            selected = k;
            app.open = null;
            app.interacted = true;
          }
          app.frame.records.push({ kind: "option", id: oid, label: t });
        });
      }
      return selected;
    },
    radio(i, lp, sel) {
      const label = str(i);
      const id = ident(label);
      const options = list(lp).map(str);
      let selected = sel;
      if (app.values.has(id)) {
        selected = app.values.get(id);
        app.values.delete(id);
      }
      options.forEach((t, k) => {
        if (app.clicks.delete(`${id}/${t}`)) selected = k;
      });
      if (selected !== sel) app.interacted = true;
      const rec = add({ kind: "radio", id, label, options, selected });
      options.forEach((t) => app.frame.records.push({ kind: "radio_item", id: `${id}/${t}`, label: t, parent: rec }));
      return selected;
    },
    separator() {
      add({ kind: "separator", id: autoId("sep"), inRow: groupKind() === "row" });
    },
    spacer(px) {
      add({ kind: "spacer", id: autoId("sp"), px: Math.max(0, px), inRow: groupKind() === "row" });
    },
    progress(f) {
      add({ kind: "progress", id: autoId("pr"), value: Number.isNaN(f) ? 0 : Math.min(1, Math.max(0, f)) });
    },
    begin_row() {
      const r = add({ kind: "row", id: ident("\u0001row"), children: [] });
      cur().stack.push(r);
    },
    begin_column() {
      const r = add({ kind: "column", id: ident("\u0001col"), children: [] });
      cur().stack.push(r);
    },
    end_group() {
      const f = cur();
      if (f.stack.length > 1) f.stack.pop();
    },
    request_redraw() {
      cur();
      app.redraw = true;
    },
    close() {
      cur();
      app.close = true;
    },
    set_dark(d) {
      dark = d !== 0;
    },
    is_dark: () => (dark ? 1 : 0),
    time() {
      cur();
      return app.time;
    },
    width: () => (app ? app.w : 0),
    height: () => (app ? app.h : 0),
    canvas(w, h) {
      const f = cur();
      const id = ident("canvas");
      const rec = add({ kind: "canvas", id, label: id, w: Math.max(1, w), h: Math.max(1, h), ops: [] });
      f.canvases.push(rec);
      return f.canvases.length - 1;
    },
    cv_clear: (cv, c) => void canvasOf(cv).ops.push(["clear", color(c)]),
    cv_line: (cv, a, b, c, d, k) => void canvasOf(cv).ops.push(["line", a, b, c, d, color(k)]),
    cv_rect: (cv, a, b, c, d, k) => void canvasOf(cv).ops.push(["rect", a, b, c, d, color(k)]),
    cv_fill_rect: (cv, a, b, c, d, k) => void canvasOf(cv).ops.push(["fill_rect", a, b, c, d, color(k)]),
    cv_circle: (cv, a, b, r, k) => void canvasOf(cv).ops.push(["circle", a, b, r, color(k)]),
    cv_fill_circle: (cv, a, b, r, k) => void canvasOf(cv).ops.push(["fill_circle", a, b, r, color(k)]),
    cv_text: (cv, x, y, s, k) => void canvasOf(cv).ops.push(["text", x, y, str(s), color(k)]),
    cv_polyline: (cv, xs, ys, k) => void canvasOf(cv).ops.push(["polyline", f64s(xs), f64s(ys), color(k)]),
    cv_mouse_x(cv) {
      const c = canvasOf(cv);
      return app.hover === c.id ? (app.mouse.get(c.id) || [-1, -1])[0] : -1;
    },
    cv_mouse_y(cv) {
      const c = canvasOf(cv);
      return app.hover === c.id ? (app.mouse.get(c.id) || [-1, -1])[1] : -1;
    },
    cv_down(cv) {
      const c = canvasOf(cv);
      return app.down.has(c.id) ? 1 : 0;
    },
  };
}
