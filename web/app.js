// Firefly's component UI in the browser (std/app.ffx, docs/ui.md): the host of the reconciler.
// `firefly build --target wasm` embeds this file in the generated glue when a program calls
// run_app(); the runtime's builtins (rt-c/app.c) are Wasm imports from module "firefly_app".
//
// The program sends batches of ops (create element, set/remove property, set children, destroy,
// style rule, window, timer, history, ...); they are applied to real DOM elements styled with
// real CSS (flexbox), so pages are accessible, selectable and indexable. DOM events are queued
// as strings and the program's deliver closure is called (it polls them, re-renders and
// commits the minimal patches). Server-rendered markup (`render_page`) is hydrated: elements
// carrying `data-ff` ids are adopted instead of created.
//
// host: { exports(), u8(), dv(), readString(ptr), newString(str), env, fail(msg), report(err), flush() }
// options: { root: Element (default #app, else document.body) }

export function fireflyApp(host, options = {}) {
  const hasDom = typeof document !== "undefined" && !!document.createElement;
  const RS = "\u001e";
  const US = "\u001f";
  const nodes = new Map(); // id -> element
  const queue = [];
  const timers = new Map();
  const files = new Map();
  const rules = new Set();
  const windows = new Map(); // win id -> container
  let deliverFn = 0;
  let delivering = false;
  let again = false;
  let prevent = false;
  let hydrate = null; // Map id -> element while adopting server-rendered markup
  let sheet = null;
  let rootContainer = null;
  let focusedId = 0;

  const str = (p) => host.readString(p >>> 0);
  const newStr = (s) => host.newString(s) >>> 0;

  // ---------------------------------------------------------------- delivering events
  function push(parts) {
    queue.push(parts.map((p) => String(p).replace(/[\u001e\u001f]/g, " ")).join(US));
  }
  function deliver() {
    if (!deliverFn) return;
    if (delivering) {
      again = true;
      return;
    }
    delivering = true;
    try {
      do {
        again = false;
        host.exports().ff_call_closure0(deliverFn);
      } while (again && queue.length);
    } catch (e) {
      host.report(e);
    } finally {
      delivering = false;
      host.flush();
    }
    if (queue.length) queueMicrotask(deliver);
  }
  function fire(parts) {
    push(parts);
    deliver();
  }

  // ---------------------------------------------------------------- elements
  const idOf = (el) => {
    while (el && el !== document) {
      if (el.__ffid) return el.__ffid;
      el = el.parentNode;
    }
    return 0;
  };
  const listens = (id, ev) => {
    let el = nodes.get(id);
    while (el) {
      if (el.__ffon && el.__ffon.has(ev)) return true;
      el = el.parentNode;
    }
    return false;
  };
  const mods = (e) => (e.ctrlKey ? "c" : "") + (e.shiftKey ? "s" : "") + (e.altKey ? "a" : "") + (e.metaKey ? "m" : "");
  function pointer(type, id, e, button) {
    const el = nodes.get(id);
    const r = el ? el.getBoundingClientRect() : { left: 0, top: 0, width: 0, height: 0 };
    return [type, id, e.clientX - r.left, e.clientY - r.top, e.clientX, e.clientY, r.width, r.height, button, mods(e)];
  }

  function create(id, kind, tag) {
    let el = hydrate && hydrate.get(id);
    if (el && el.tagName.toLowerCase() === (tag || "div")) {
      hydrate.delete(id);
    } else {
      el = document.createElement(tag || "div");
      el.className = "ff";
    }
    el.__ffid = id;
    el.__ffkind = kind;
    el.setAttribute("data-ff", id);
    if (kind === "canvas" && !el.__canvas) {
      const c = document.createElement("canvas");
      c.style.cssText = "position:absolute;left:0;top:0;width:100%;height:100%;display:block";
      el.textContent = "";
      el.appendChild(c);
      el.__canvas = c;
      observeSize(el);
    }
    nodes.set(id, el);
    return el;
  }

  const sizeObserver = typeof ResizeObserver !== "undefined" ? new ResizeObserver((entries) => {
    for (const en of entries) {
      const el = en.target;
      const w = Math.round(en.contentRect.width * 100) / 100, h = Math.round(en.contentRect.height * 100) / 100;
      if (el.__ffkind === "canvas") drawCanvas(el);
      if (el.__ffon && el.__ffon.has("resize")) push(["resize", el.__ffid, el.__ffkind === "canvas" ? w : el.offsetWidth, el.__ffkind === "canvas" ? h : el.offsetHeight]);
      if (el.__ffon && el.__ffon.has("scroll")) push(["scroll", el.__ffid, el.scrollTop, el.scrollLeft, el.clientHeight, el.clientWidth, el.scrollHeight]);
    }
    if (queue.length) deliver();
  }) : null;
  function observeSize(el) {
    if (sizeObserver && !el.__observed) {
      el.__observed = true;
      sizeObserver.observe(el);
    }
  }

  function setOn(el, list) {
    const set = new Set(list ? list.split(",") : []);
    el.__ffon = set;
    const id = el.__ffid;
    const add = (dom, fn, opts) => {
      el.__fflisten = el.__fflisten || {};
      if (el.__fflisten[dom]) return;
      el.__fflisten[dom] = true;
      el.addEventListener(dom, fn, opts);
    };
    if (set.has("input")) add("input", () => fire(["input", id, el.value]));
    if (set.has("change")) add("change", () => fire(["change", id, el.value]));
    if (set.has("focus")) add("focus", () => fire(["focus", id]));
    if (set.has("blur")) add("blur", () => fire(["blur", id]));
    if (set.has("enter")) add("pointerenter", () => fire(["enter", id]));
    if (set.has("leave")) add("pointerleave", () => fire(["leave", id]));
    if (set.has("move")) add("pointermove", (e) => fire(pointer("move", id, e, e.buttons & 1)));
    if (set.has("up")) add("pointerup", (e) => fire(pointer("up", id, e, e.button)));
    if (set.has("move") || set.has("up")) add("pointerdown", (e) => { try { el.setPointerCapture(e.pointerId); } catch {} });
    if (set.has("scroll")) {
      add("scroll", () => fire(["scroll", id, el.scrollTop, el.scrollLeft, el.clientHeight, el.clientWidth, el.scrollHeight]), { passive: true });
      observeSize(el);
    }
    if (set.has("resize")) observeSize(el);
  }

  function setProp(el, k, v) {
    switch (k) {
      case "text":
        if (el.__ffkind !== "canvas" && el.textContent !== v) el.textContent = v;
        break;
      case "value":
        if (el.value !== v) el.value = v;
        break;
      case "class":
        el.className = v ? "ff " + v : "ff";
        break;
      case "on":
        setOn(el, v);
        break;
      case "disabled":
        el.disabled = true;
        el.setAttribute("disabled", "");
        break;
      case "draw":
        el.__draw = v;
        drawCanvas(el);
        break;
      case "cw":
      case "ch":
      case "nav":
        break;
      default:
        el.setAttribute(k, v);
    }
  }
  function removeProp(el, k) {
    if (k === "text") el.textContent = "";
    else if (k === "value") el.value = "";
    else if (k === "disabled") {
      el.disabled = false;
      el.removeAttribute("disabled");
    } else el.removeAttribute(k);
  }
  function setChildren(el, ids) {
    const want = ids.map((i) => nodes.get(i)).filter(Boolean);
    let ref = el.__canvas ? el.__canvas.nextSibling : el.firstChild;
    for (const c of want) {
      if (c === ref) ref = ref.nextSibling;
      else el.insertBefore(c, ref);
    }
    // anything after the wanted children (stale server-rendered nodes, text) goes
    while (ref) {
      const n = ref.nextSibling;
      if (ref !== el.__canvas) ref.remove();
      ref = n;
    }
  }
  function destroy(el) {
    const walk = (e) => {
      if (e.__ffid) nodes.delete(e.__ffid);
      for (const c of e.children) walk(c);
    };
    walk(el);
    if (sizeObserver && el.__observed) sizeObserver.unobserve(el);
    el.remove();
  }

  function addRule(sel, css) {
    if (rules.has(sel)) return;
    rules.add(sel);
    if (!sheet) {
      const st = document.createElement("style");
      st.id = "ff-rules";
      document.head.appendChild(st);
      sheet = st.sheet;
    }
    try {
      // `.ff.fXXXX` outranks the base rules (`.ff`, `:where(span).ff`) wherever they are,
      // also those of a server-rendered sheet that comes later in the document
      const s2 = sel.startsWith(".f") ? ".ff" + sel : sel;
      sheet.insertRule(`${s2}{${css}}`, sheet.cssRules.length);
    } catch {
      /* a declaration the browser rejects */
    }
  }

  // ---------------------------------------------------------------- canvas
  function drawCanvas(el) {
    const c = el.__canvas;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    const w = el.clientWidth, h = el.clientHeight;
    if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
      c.width = Math.round(w * dpr);
      c.height = Math.round(h * dpr);
    }
    const g = c.getContext("2d");
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, w, h);
    const cmds = el.__draw || "";
    if (!cmds) return;
    for (const cmd of cmds.split("\u001d")) {
      const f = cmd.split("\u001c");
      const n = (i) => Number(f[i]);
      const pts = (i) => (f[i] || "").split(",").map(Number);
      switch (f[0]) {
        case "C": g.fillStyle = f[1]; g.fillRect(0, 0, w, h); break;
        case "R": g.fillStyle = f[5]; g.fillRect(n(1), n(2), n(3), n(4)); break;
        case "Q": g.fillStyle = f[6]; g.beginPath(); g.roundRect ? g.roundRect(n(1), n(2), n(3), n(4), n(5)) : g.rect(n(1), n(2), n(3), n(4)); g.fill(); break;
        case "r": g.strokeStyle = f[6]; g.lineWidth = n(5); g.strokeRect(n(1) + n(5) / 2, n(2) + n(5) / 2, n(3) - n(5), n(4) - n(5)); break;
        case "L": g.strokeStyle = f[6]; g.lineWidth = n(5); g.lineCap = "round"; g.beginPath(); g.moveTo(n(1), n(2)); g.lineTo(n(3), n(4)); g.stroke(); break;
        case "O": g.fillStyle = f[4]; g.beginPath(); g.arc(n(1), n(2), n(3), 0, Math.PI * 2); g.fill(); break;
        case "o": g.strokeStyle = f[5]; g.lineWidth = n(4); g.beginPath(); g.arc(n(1), n(2), n(3), 0, Math.PI * 2); g.stroke(); break;
        case "P": {
          const p = pts(3);
          g.strokeStyle = f[2]; g.lineWidth = n(1); g.lineJoin = "round"; g.lineCap = "round";
          g.beginPath();
          for (let i = 0; i + 1 < p.length; i += 2) (i ? g.lineTo : g.moveTo).call(g, p[i], p[i + 1]);
          g.stroke();
          break;
        }
        case "G": {
          const p = pts(2);
          g.fillStyle = f[1];
          g.beginPath();
          for (let i = 0; i + 1 < p.length; i += 2) (i ? g.lineTo : g.moveTo).call(g, p[i], p[i + 1]);
          g.closePath();
          g.fill();
          break;
        }
        case "T": {
          g.fillStyle = f[4];
          g.font = `${n(3)}px "DejaVu Sans", Verdana, sans-serif`;
          g.textBaseline = "top";
          const lines = (f[5] || "").split("\n");
          lines.forEach((l, i) => g.fillText(l, n(1), n(2) + i * n(3) * 1.2 + n(3) * 0.1));
          break;
        }
      }
    }
  }

  // ---------------------------------------------------------------- windows (panels)
  function openPanel(win, title, w, h) {
    const panel = document.createElement("div");
    panel.setAttribute("role", "dialog");
    panel.style.cssText = `position:fixed;left:50%;top:50%;transform:translate(-50%,-50%);width:${w}px;height:${h}px;max-width:95vw;max-height:90vh;display:flex;flex-direction:column;background:#fff;border:1px solid #d0d5dd;border-radius:10px;box-shadow:0 10px 40px rgba(0,0,0,.3);z-index:2000;overflow:hidden`;
    const bar = document.createElement("div");
    bar.style.cssText = "display:flex;align-items:center;justify-content:space-between;padding:6px 10px;background:#eef0f3;font:13px system-ui,sans-serif;color:#1f2328";
    const t = document.createElement("span");
    t.textContent = title;
    const x = document.createElement("button");
    x.textContent = "✕";
    x.setAttribute("aria-label", "Close");
    x.style.cssText = "border:none;background:none;cursor:pointer;font-size:14px";
    x.onclick = () => fire(["close", win]);
    bar.append(t, x);
    const body = document.createElement("div");
    body.style.cssText = "flex:1;display:flex;flex-direction:column;min-height:0;position:relative";
    panel.append(bar, body);
    document.body.appendChild(panel);
    windows.set(win, { body, panel, title: t });
  }

  // ---------------------------------------------------------------- ops
  function apply(ops) {
    for (const op of ops.split(RS)) {
      const f = op.split(US);
      const id = Number(f[1]);
      switch (f[0]) {
        case "c": create(id, f[2], f[3]); break;
        case "p": { const el = nodes.get(id); if (el) setProp(el, f[2], f[3] ?? ""); break; }
        case "r": { const el = nodes.get(id); if (el) removeProp(el, f[2]); break; }
        case "k": { const el = nodes.get(id); if (el) setChildren(el, f[2] ? f[2].split(",").map(Number) : []); break; }
        case "d": { const el = nodes.get(id); if (el) destroy(el); break; }
        case "s": addRule(f[1], f[2]); break;
        case "B":
          if (!document.getElementById("ff-styles") && !document.getElementById("ff-base")) {
            const st = document.createElement("style");
            st.id = "ff-base";
            st.textContent = f[1];
            document.head.prepend(st);
          }
          break;
        case "R": {
          const root = nodes.get(Number(f[2]));
          const c = id === 1 ? rootContainer : windows.get(id) && windows.get(id).body;
          if (c && root && root.parentNode !== c) {
            c.replaceChildren(root);
          }
          if (id === 1 && hydrate) {
            hydrate = null;
          }
          break;
        }
        case "W": openPanel(id, f[2], Number(f[3]), Number(f[4])); break;
        case "X": { const w = windows.get(id); if (w) { w.panel.remove(); windows.delete(id); } break; }
        case "T": if (id === 1) document.title = f[2]; else if (windows.get(id)) windows.get(id).title.textContent = f[2]; break;
        case "t": timers.set(id, setTimeout(() => { timers.delete(id); fire(["timer", 0, id]); }, Number(f[2]))); break;
        case "i": timers.set(id, setInterval(() => fire(["timer", 0, id]), Number(f[2]))); break;
        case "x": { const t = timers.get(id); if (t) { clearTimeout(t); clearInterval(t); timers.delete(id); } break; }
        case "h": if (f[1] === "push") history.pushState({}, "", f[2]); else history.replaceState({}, "", f[2]); break;
        case "F": { const el = document.getElementById(f[1]); if (el) el.focus(); break; }
        case "Q": break;
      }
    }
  }

  // ---------------------------------------------------------------- delegated DOM events
  function installGlobal() {
    const root = () => {
      const r = rootContainer && rootContainer.firstElementChild;
      return r && r.__ffid ? r.__ffid : 0;
    };
    document.addEventListener("click", (e) => {
      const id = idOf(e.target);
      if (!id) return;
      const el = nodes.get(id);
      // in-app links navigate through the router
      let a = e.target.closest && e.target.closest("a[href]");
      if (a && a.__ffid && a.getAttribute("href").startsWith("/") && !e.ctrlKey && !e.metaKey) e.preventDefault();
      if (el && el.disabled) return;
      if (listens(id, "click")) fire(pointer("click", id, e, 0));
    });
    document.addEventListener("dblclick", (e) => {
      const id = idOf(e.target);
      if (id && listens(id, "dblclick")) fire(pointer("dblclick", id, e, 0));
    });
    document.addEventListener("pointerdown", (e) => {
      const id = idOf(e.target);
      if (id && listens(id, "down")) fire(pointer("down", id, e, e.button));
    });
    document.addEventListener("contextmenu", (e) => {
      const id = idOf(e.target);
      if (id && listens(id, "ctx")) {
        e.preventDefault();
        fire(pointer("ctx", id, e, 2));
      }
    });
    document.addEventListener("submit", (e) => {
      const id = idOf(e.target);
      if (id) {
        e.preventDefault();
        if (listens(id, "submit")) fire(["submit", id]);
      }
    });
    document.addEventListener("keydown", (e) => {
      let id = idOf(document.activeElement);
      if (!id) id = root();
      if (!id) return;
      prevent = false;
      fire(["key", id, e.key, mods(e)]);
      if (prevent) e.preventDefault();
      prevent = false;
    });
    document.addEventListener("focusin", (e) => { focusedId = idOf(e.target); });
    window.addEventListener("popstate", () => fire(["route", 0, location.pathname + location.search]));
  }

  // ---------------------------------------------------------------- files
  function openFile(id) {
    const inp = document.createElement("input");
    inp.type = "file";
    inp.onchange = async () => {
      const f = inp.files && inp.files[0];
      if (!f) return;
      files.set(id, await f.text());
      fire(["file", id, f.name + US + "1"]);
    };
    inp.click();
  }
  function saveFile(id, name, content) {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([content], { type: "text/plain" }));
    a.download = name || "download.txt";
    document.body.appendChild(a);
    a.click();
    setTimeout(() => { URL.revokeObjectURL(a.href); a.remove(); }, 1000);
    setTimeout(() => fire(["file", id, a.download]), 0);
  }

  // ---------------------------------------------------------------- imports
  host.redraw = () => { if (deliverFn) fire(["flush", 0]); };
  return {
    run(title, w, h, closure) {
      deliverFn = closure;
      if (!hasDom) {
        // no DOM (Node): run the first render only, so programs can be smoke-tested
        push(["flush", 0]);
        deliver();
        return;
      }
      rootContainer = options.root || document.getElementById("app") || document.body;
      if (rootContainer.hasAttribute && rootContainer.hasAttribute("data-ff-ssr")) {
        hydrate = new Map();
        for (const el of rootContainer.querySelectorAll("[data-ff]")) hydrate.set(Number(el.getAttribute("data-ff")), el);
        for (const st of document.querySelectorAll("#ff-styles")) {
          // rules already in the server-rendered sheet
          for (const r of st.sheet ? st.sheet.cssRules : []) if (r.selectorText) rules.add(r.selectorText);
        }
      }
      document.title = str(title) || document.title;
      installGlobal();
      push(["flush", 0]);
      deliver();
    },
    commit(ops) {
      if (!hasDom) return;
      apply(str(ops));
    },
    poll() {
      return newStr(queue.length ? queue.shift() : "");
    },
    call(cmd, arg) {
      const c = str(cmd), a = str(arg);
      const r = callJs(c, a);
      return newStr(r == null ? "" : r);
    },
  };
  function callJs(c, a) {
      switch (c) {
        case "location": return hasDom ? location.pathname + location.search : "/";
        case "prevent": prevent = true; return "";
        case "clip_set": try { navigator.clipboard.writeText(a); } catch {} return "";
        case "open_file": openFile(Number(a.split(US)[0])); return "";
        case "save_file": { const p = a.split(US); saveFile(Number(p[0]), p[1], p.slice(2).join(US)); return ""; }
        case "file_content": { const s = files.get(Number(a)) || ""; files.delete(Number(a)); return s; }
        case "store_get": try { return localStorage.getItem("ff:" + a) || ""; } catch { return ""; }
        case "store_set": { const i = a.indexOf(US); try { localStorage.setItem("ff:" + a.slice(0, i), a.slice(i + 1)); } catch {} return ""; }
        default: return "";
      }
  }
}
