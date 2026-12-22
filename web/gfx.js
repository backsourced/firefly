// Firefly game engine in the browser: the `__gfx_*` / `__audio_*` builtins (docs/gfx.md §7,
// docs/games.md) on WebGL2 + WebAudio. Embedded into the generated glue by
// `firefly build --target wasm` when a program uses the engine; the C side is rt-c/gfx.c.
//
// It mirrors the native runtime (rt/src/gfx): draws are recorded into a frame (commands +
// instance arrays, merged as they are recorded), then sorted by (render target, layer, call
// order) and batched at present(): 2D quads are instanced, 3D opaque meshes are grouped by
// material/mesh and instanced, transparent ones drawn back to front; one shadow-casting
// directional light (PCF), point lights, sky gradient, skinned meshes (joint palettes in a
// float texture), MSAA, sRGB-correct blending, virtual resolution with letterboxing.
// Without WebGL (Node.js) it is a null renderer, like the native one in scripted runs.
//
// The game loop: run_game() calls gfx_run_async(frame closure); in a page frames then run
// from requestAnimationFrame (scripted runs advance exactly 1/60 s per frame). Assets are
// fetched and decoded before main() (preload), so Texture.load / Sound.load stay synchronous.

export function fireflyGfx(host, opts) {
  const isNode = typeof process !== "undefined" && !!(process.versions && process.versions.node) && typeof document === "undefined";
  const hasDom = typeof document !== "undefined";
  const X = () => host.exports();
  const u8 = () => host.u8();
  const str = (p) => host.readString(p);
  const farr = (p) => {
    p = Number(p) >>> 0;
    if (!p) return new Float64Array(0);
    const n = Number(new DataView(u8().buffer).getBigInt64(p, true));
    return new Float64Array(u8().buffer, p + 8, n);
  };
  const iarr = (p) => {
    p = Number(p) >>> 0;
    if (!p) return new BigInt64Array(0);
    const n = Number(new DataView(u8().buffer).getBigInt64(p, true));
    return new BigInt64Array(u8().buffer, p + 8, n);
  };
  const fail = (msg) => host.fail(msg);
  const env = host.env || {};
  const params = typeof location !== "undefined" ? new URLSearchParams(location.search) : new URLSearchParams("");

  // ------------------------------------------------------------------ colours & maths
  const colorBytes = (c) => {
    c = Number(c);
    const hi = Math.floor(c / 16777216) & 255;
    return [(c >> 16) & 255, (c >> 8) & 255, c & 255, 255 - hi];
  };
  const s2l = (c) => (c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4));
  const colorLinear = (c) => {
    const b = colorBytes(c);
    return [s2l(b[0] / 255), s2l(b[1] / 255), s2l(b[2] / 255), b[3] / 255];
  };
  const M = {
    I: () => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
    mul(a, b) {
      const r = new Array(16).fill(0);
      for (let c = 0; c < 4; c++) for (let row = 0; row < 4; row++) {
        let s = 0;
        for (let k = 0; k < 4; k++) s += a[k * 4 + row] * b[c * 4 + k];
        r[c * 4 + row] = s;
      }
      return r;
    },
    tp(m, p) {
      const r = [0, 0, 0, 0];
      for (let row = 0; row < 4; row++) r[row] = m[row] * p[0] + m[4 + row] * p[1] + m[8 + row] * p[2] + m[12 + row];
      return r;
    },
    sub: (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]],
    cross: (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]],
    dot: (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2],
    norm(a) {
      const l = Math.sqrt(M.dot(a, a));
      return l < 1e-20 ? [0, 0, 0] : [a[0] / l, a[1] / l, a[2] / l];
    },
    lookAt(eye, t, up) {
      const f = M.norm(M.sub(t, eye));
      let s = M.norm(M.cross(f, up));
      if (M.dot(s, s) < 0.5) s = M.norm(M.cross(f, Math.abs(f[1]) > 0.9 ? [0, 0, 1] : [0, 1, 0]));
      const u = M.cross(s, f);
      return [s[0], u[0], -f[0], 0, s[1], u[1], -f[1], 0, s[2], u[2], -f[2], 0, -M.dot(s, eye), -M.dot(u, eye), M.dot(f, eye), 1];
    },
    persp(fovy, aspect, n, f) {
      const k = 1 / Math.tan(fovy / 2), nf = 1 / (n - f);
      return [k / aspect, 0, 0, 0, 0, k, 0, 0, 0, 0, f * nf, -1, 0, 0, n * f * nf, 0];
    },
    ortho: (l, r, b, t, n, f) => [2 / (r - l), 0, 0, 0, 0, 2 / (t - b), 0, 0, 0, 0, 1 / (n - f), 0, -(r + l) / (r - l), -(t + b) / (t - b), n / (n - f), 1],
    trs(p, q, s) {
      let [x, y, z, w] = q;
      const l = Math.hypot(x, y, z, w);
      if (l > 1e-20) { x /= l; y /= l; z /= l; w /= l; } else { x = y = z = 0; w = 1; }
      const xx = x * x, yy = y * y, zz = z * z, xy = x * y, xz = x * z, yz = y * z, wx = w * x, wy = w * y, wz = w * z;
      return [(1 - 2 * (yy + zz)) * s[0], 2 * (xy + wz) * s[0], 2 * (xz - wy) * s[0], 0, 2 * (xy - wz) * s[1], (1 - 2 * (xx + zz)) * s[1], 2 * (yz + wx) * s[1], 0,
        2 * (xz + wy) * s[2], 2 * (yz - wx) * s[2], (1 - 2 * (xx + yy)) * s[2], 0, p[0], p[1], p[2], 1];
    },
    inverse(m) {
      const inv = new Array(16);
      inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15] + m[9] * m[7] * m[14] + m[13] * m[6] * m[11] - m[13] * m[7] * m[10];
      inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15] - m[8] * m[7] * m[14] - m[12] * m[6] * m[11] + m[12] * m[7] * m[10];
      inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15] + m[8] * m[7] * m[13] + m[12] * m[5] * m[11] - m[12] * m[7] * m[9];
      inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14] - m[8] * m[6] * m[13] - m[12] * m[5] * m[10] + m[12] * m[6] * m[9];
      inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15] - m[9] * m[3] * m[14] - m[13] * m[2] * m[11] + m[13] * m[3] * m[10];
      inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15] + m[8] * m[3] * m[14] + m[12] * m[2] * m[11] - m[12] * m[3] * m[10];
      inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15] - m[8] * m[3] * m[13] - m[12] * m[1] * m[11] + m[12] * m[3] * m[9];
      inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14] + m[8] * m[2] * m[13] + m[12] * m[1] * m[10] - m[12] * m[2] * m[9];
      inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15] + m[5] * m[3] * m[14] + m[13] * m[2] * m[7] - m[13] * m[3] * m[6];
      inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15] - m[4] * m[3] * m[14] - m[12] * m[2] * m[7] + m[12] * m[3] * m[6];
      inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15] + m[4] * m[3] * m[13] + m[12] * m[1] * m[7] - m[12] * m[3] * m[5];
      inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14] - m[4] * m[2] * m[13] - m[12] * m[1] * m[6] + m[12] * m[2] * m[5];
      inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11] - m[5] * m[3] * m[10] - m[9] * m[2] * m[7] + m[9] * m[3] * m[6];
      inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11] + m[4] * m[3] * m[10] + m[8] * m[2] * m[7] - m[8] * m[3] * m[6];
      inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11] - m[4] * m[3] * m[9] - m[8] * m[1] * m[7] + m[8] * m[3] * m[5];
      inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10] + m[4] * m[2] * m[9] + m[8] * m[1] * m[6] - m[8] * m[2] * m[5];
      const det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
      if (Math.abs(det) < 1e-30) return M.I();
      return inv.map((v) => v / det);
    },
    normal(m) {
      // inverse transpose of the upper 3x3, as three vec4 columns
      const a = m[0], b = m[4], c = m[8], d = m[1], e = m[5], f = m[9], g = m[2], h = m[6], i = m[10];
      const A = e * i - f * h, B = -(d * i - f * g), C = d * h - e * g;
      const det = a * A + b * B + c * C;
      const k = Math.abs(det) < 1e-20 ? 0 : 1 / det;
      // columns of the cofactor matrix
      return [A * k, -(b * i - c * h) * k, (b * f - c * e) * k, 0, B * k, (a * i - c * g) * k, -(a * f - c * d) * k, 0, C * k, -(a * h - b * g) * k, (a * e - b * d) * k, 0];
    },
  };
  const cam3ViewProj = (c, aspect) => {
    const view = M.lookAt(c.eye, c.target, c.up);
    let proj;
    if (c.ortho > 0) { const h = c.ortho / 2; proj = M.ortho(-h * aspect, h * aspect, -h, h, c.near, c.far); }
    else proj = M.persp(c.fov, aspect, c.near, c.far);
    return M.mul(proj, view);
  };
  const cam2Matrix = (c, w, h, pixelArt) => {
    const proj = [2 / w, 0, 0, 0, 0, -2 / h, 0, 0, 0, 0, 1, 0, -1, 1, 0, 1];
    if (c.screen) return proj;
    let cx = c.x, cy = c.y;
    if (pixelArt) { cx = Math.round(cx * c.zoom) / c.zoom; cy = Math.round(cy * c.zoom) / c.zoom; }
    const ha = -c.rot / 2;
    const view = M.mul(M.trs([w / 2, h / 2, 0], [0, 0, Math.sin(ha), Math.cos(ha)], [c.zoom, c.zoom, 1]), M.trs([-cx, -cy, 0], [0, 0, 0, 1], [1, 1, 1]));
    return M.mul(proj, view);
  };

  // ------------------------------------------------------------------ input tables
  const KEY_NAMES = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "Space", "Enter", "Escape", "Tab", "Backspace", "Delete", "Insert", "Home", "End", "PageUp", "PageDown",
    "Left", "Right", "Up", "Down", "LShift", "RShift", "LCtrl", "RCtrl", "LAlt", "RAlt", "LSuper", "RSuper",
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    "Minus", "Equal", "LeftBracket", "RightBracket", "Backslash", "Semicolon", "Quote", "Backquote", "Comma", "Period", "Slash",
    "Num0", "Num1", "Num2", "Num3", "Num4", "Num5", "Num6", "Num7", "Num8", "Num9", "NumAdd", "NumSubtract", "NumMultiply", "NumDivide", "NumEnter", "NumDecimal", "CapsLock"];
  const CODES = ["KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX", "KeyY", "KeyZ",
    "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9", "Space", "Enter", "Escape", "Tab", "Backspace", "Delete", "Insert", "Home", "End", "PageUp", "PageDown",
    "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight",
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    "Minus", "Equal", "BracketLeft", "BracketRight", "Backslash", "Semicolon", "Quote", "Backquote", "Comma", "Period", "Slash",
    "Numpad0", "Numpad1", "Numpad2", "Numpad3", "Numpad4", "Numpad5", "Numpad6", "Numpad7", "Numpad8", "Numpad9", "NumpadAdd", "NumpadSubtract", "NumpadMultiply", "NumpadDivide", "NumpadEnter", "NumpadDecimal", "CapsLock"];
  const codeIndex = new Map(CODES.map((c, i) => [c, i]));
  const keySel = (name) => {
    const either = { Shift: [51, 52], Ctrl: [53, 54], Control: [53, 54], Alt: [55, 56], Super: [57, 58], Meta: [57, 58], Cmd: [57, 58] }[name];
    if (either) return either;
    if (name === "Return") return [37];
    if (name === "Esc") return [38];
    if (name === " ") return [36];
    if (name.length === 1) {
      const c = name.toUpperCase();
      if (c >= "A" && c <= "Z") return [c.charCodeAt(0) - 65];
    }
    const i = KEY_NAMES.findIndex((k) => k.toLowerCase() === name.toLowerCase());
    return i >= 0 ? [i] : null;
  };
  const PAD_BUTTONS = ["A", "B", "X", "Y", "LB", "RB", "LT", "RT", "Back", "Start", "Guide", "LStick", "RStick", "DPadUp", "DPadDown", "DPadLeft", "DPadRight"];
  const PAD_ALIAS = { South: "A", Cross: "A", East: "B", Circle: "B", West: "X", Square: "X", North: "Y", Triangle: "Y", Select: "Back", L1: "LB", R1: "RB", L2: "LT", R2: "RT", Up: "DPadUp", Down: "DPadDown", Left: "DPadLeft", Right: "DPadRight" };
  const padButton = (n) => { const a = PAD_ALIAS[n] || n; return PAD_BUTTONS.findIndex((b) => b.toLowerCase() === a.toLowerCase()); };
  const PAD_AXES = ["LeftX", "LeftY", "RightX", "RightY", "LT", "RT"];
  const padAxis = (n) => PAD_AXES.findIndex((b) => b.toLowerCase() === n.toLowerCase());
  const STD_TO_PAD = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 10];

  const newInput = () => ({
    down: new Uint8Array(128), pressed: new Uint8Array(128), released: new Uint8Array(128), text: "",
    mouse: [0, 0], delta: [0, 0], wheel: [0, 0], buttons: new Uint8Array(5), bpressed: new Uint8Array(5), breleased: new Uint8Array(5), pads: [],
  });
  const newPad = (name) => ({ name, connected: true, down: new Uint8Array(17), pressed: new Uint8Array(17), released: new Uint8Array(17), axes: new Float32Array(6) });
  function setKey(I, k, d) {
    if (k < 0 || k >= 128) return;
    if (d && !I.down[k]) I.pressed[k] = 1;
    if (!d && I.down[k]) I.released[k] = 1;
    I.down[k] = d ? 1 : 0;
  }
  function setButton(I, b, d) {
    if (b < 0 || b >= 5) return;
    if (d && !I.buttons[b]) I.bpressed[b] = 1;
    if (!d && I.buttons[b]) I.breleased[b] = 1;
    I.buttons[b] = d ? 1 : 0;
  }
  function setPad(p, b, d) {
    if (b < 0 || b >= 17) return;
    if (d && !p.down[b]) p.pressed[b] = 1;
    if (!d && p.down[b]) p.released[b] = 1;
    p.down[b] = d ? 1 : 0;
  }

  // ------------------------------------------------------------------ test scripts (rt/src/gfx/input.rs)
  function parseScript(src) {
    const out = [];
    const num = (s) => { const v = Number(String(s).trim()); if (!Number.isFinite(v)) throw new Error(`expected a number, got '${String(s).trim()}'`); return v; };
    const pair = (s) => { const i = s.indexOf(","); if (i < 0) throw new Error(`expected 'x,y', got '${s}'`); return [num(s.slice(0, i)), num(s.slice(i + 1))]; };
    const keyOne = (n) => { const k = keySel(n.trim()); if (!k) throw new Error(`unknown key '${n.trim()}'`); return k[0]; };
    const mb = (s) => { s = s.trim(); if (s === "" || s === "left" || s === "0") return 0; if (s === "right" || s === "1") return 1; if (s === "middle" || s === "2") return 2; throw new Error(`unknown mouse button '${s}' (left, right, middle)`); };
    const pb = (s) => { const b = padButton(s.trim()); if (b < 0) throw new Error(`unknown gamepad button '${s.trim()}'`); return b; };
    for (const raw of src.split(";")) {
      const step = raw.trim();
      if (!step) continue;
      const ci = step.indexOf(":");
      const cmd = ci >= 0 ? step.slice(0, ci).trim() : step;
      const arg = ci >= 0 ? step.slice(ci + 1).trim() : "";
      try {
        switch (cmd) {
          case "frames": case "wait": out.push(["wait", arg ? num(arg) : 1]); break;
          case "key": case "tap": for (const k of arg.split(",")) { const c = keyOne(k); out.push(["kd", c], ["wait", 1], ["ku", c]); } break;
          case "down": out.push(["kd", keyOne(arg)]); break;
          case "up": out.push(["ku", keyOne(arg)]); break;
          case "hold": { const [k, n] = arg.includes("=") ? arg.split("=") : [arg, "1"]; const c = keyOne(k); out.push(["kd", c], ["wait", num(n)], ["ku", c]); break; }
          case "mouse": case "move": out.push(["mm", ...pair(arg)]); break;
          case "click": {
            const parts = arg.split(",").map((s) => s.trim());
            let b = 0;
            if (parts.length >= 2) { out.push(["mm", num(parts[0]), num(parts[1])]); if (parts.length > 2) b = mb(parts[2]); }
            else if (arg) b = mb(arg);
            out.push(["md", b], ["wait", 1], ["mu", b]);
            break;
          }
          case "mousedown": out.push(["md", mb(arg)]); break;
          case "mouseup": out.push(["mu", mb(arg)]); break;
          case "wheel": out.push(["wheel", num(arg)]); break;
          case "type": out.push(["text", arg], ["wait", 1]); break;
          case "pad": for (const b of arg.split(",")) { const x = pb(b); out.push(["pd", x], ["wait", 1], ["pu", x]); } break;
          case "padhold": { const [b, n] = arg.includes("=") ? arg.split("=") : [arg, "1"]; const x = pb(b); out.push(["pd", x], ["wait", num(n)], ["pu", x]); break; }
          case "paddown": out.push(["pd", pb(arg)]); break;
          case "padup": out.push(["pu", pb(arg)]); break;
          case "axis": case "padaxis": { const [a, v] = arg.split("="); const k = padAxis(a.trim()); if (k < 0) throw new Error(`unknown gamepad axis '${a.trim()}'`); out.push(["pa", k, num(v)]); break; }
          case "resize": out.push(["resize", ...pair(arg)]); break;
          case "quit": out.push(["quit"]); break;
          default: throw new Error("unknown step (frames, key, down, up, hold, mouse, click, mousedown, mouseup, wheel, type, pad, padhold, axis, resize, quit)");
        }
      } catch (e) {
        throw new Error(`gfx script step '${step}': ${e.message}`);
      }
    }
    return out;
  }

  // ------------------------------------------------------------------ state
  const G = {
    open: false, quit: false, ended: false, scripted: false, script: null, wait: 0, extra: 0, pendingScript: null,
    size: [960, 540], scale: 1, virt: null, pixelArt: false, msaa: 4, vsync: true,
    dt: 1 / 60, time: 0, frameNo: 0, fps: 60, last: 0, start: 0, fpsFrames: 0, fpsSince: 0,
    input: newInput(), cursor: 0, stats: { draw_calls: 0, quads: 0, triangles: 0, meshes: 0, commands: 0, passes: 0 },
    loopClosure: 0, async: false,
  };
  const R = { // resources (index = handle)
    textures: [null, { w: 1, h: 1, nearest: false, pixels: new Uint8Array([255, 255, 255, 255]), version: 1 }, { w: 1024, h: 1024, nearest: false, atlas: true, version: 1 }],
    meshes: [null],
    materials: [{ color: [1, 1, 1, 1], emissive: [0, 0, 0], metallic: 0, roughness: 0.6, unlit: false, double: false, shadows: true, wire: false, tex: 0, shader: 0, uv: [1, 1, 0, 0] }],
    shaders: [""],
    fonts: [{ family: '"DejaVu Sans", Verdana, "Segoe UI", Arial, sans-serif' }],
  };
  const TEX_WHITE = 1, TEX_FONT = 2;
  // preloaded assets
  const images = new Map(); // normalised path / "path#imageN" -> {w, h, bmp}
  const audioData = new Map(); // normalised path -> AudioBuffer or {duration, channels, rate}
  const fontFaces = new Map(); // normalised path -> family
  const normPath = (p) => {
    const out = [];
    for (const part of String(p).replace(/\\/g, "/").split("/")) {
      if (part === "" || part === ".") continue;
      if (part === ".." && out.length && out[out.length - 1] !== "..") out.pop();
      else out.push(part);
    }
    return out.join("/");
  };

  // ------------------------------------------------------------------ the frame
  class Grow {
    constructor(stride) { this.stride = stride; this.buf = new ArrayBuffer(stride * 1024); this.f = new Float32Array(this.buf); this.b = new Uint8Array(this.buf); this.n = 0; }
    add() {
      if ((this.n + 1) * this.stride > this.buf.byteLength) {
        const nb = new ArrayBuffer(this.buf.byteLength * 2);
        new Uint8Array(nb).set(this.b);
        this.buf = nb; this.f = new Float32Array(nb); this.b = new Uint8Array(nb);
      }
      return this.n++;
    }
  }
  const F = {
    cmds: [], quads: new Grow(56), tris: new Grow(20), lines: new Grow(16), models: [], skinned: [], joints: [],
    cams2: [], cams3: [], targets: [], clears: [], ambient: [0.08, 0.08, 0.1], dirs: [], points: [], shadowExtent: 0,
    target: 0, targetStack: [], layer: 0, blend: 0, cam2: 0, cam3: -1,
  };
  function frameReset() {
    F.cmds = []; F.quads.n = 0; F.tris.n = 0; F.lines.n = 0; F.models = []; F.skinned = []; F.joints = [];
    F.cams2 = [{ x: 0, y: 0, zoom: 1, rot: 0, screen: true }]; F.cams3 = []; F.targets = []; F.clears = [];
    F.ambient = [0.08, 0.08, 0.1]; F.dirs = []; F.points = []; F.shadowExtent = 0;
    F.target = 0; F.targetStack = []; F.layer = 0; F.blend = 0; F.cam2 = 0; F.cam3 = -1;
  }
  frameReset();
  function push(kind, a, b, start, end, cam) {
    const l = F.cmds[F.cmds.length - 1];
    if (l && l.target === F.target && l.layer === F.layer && l.blend === F.blend && l.cam === cam && l.kind === kind && l.a === a && l.b === b && l.end === start && kind !== "sky") {
      l.end = end;
      return;
    }
    if (!F.targets.includes(F.target)) F.targets.push(F.target);
    F.cmds.push({ target: F.target, layer: F.layer, blend: F.blend, cam, kind, a, b, start, end, i: F.cmds.length });
  }
  function quad(tex, x, y, w, h, ox, oy, rot, kind, u0, v0, u1, v1, color, param) {
    const q = F.quads, i = q.add(), o = i * 14, f = q.f;
    f[o] = x; f[o + 1] = y; f[o + 2] = w; f[o + 3] = h; f[o + 4] = ox; f[o + 5] = oy; f[o + 6] = rot; f[o + 7] = kind;
    f[o + 8] = u0; f[o + 9] = v0; f[o + 10] = u1; f[o + 11] = v1; f[o + 13] = param;
    const c = colorBytes(color), bo = i * 56 + 48;
    q.b[bo] = c[0]; q.b[bo + 1] = c[1]; q.b[bo + 2] = c[2]; q.b[bo + 3] = c[3];
    push("quads", tex, 0, i, i + 1, F.cam2);
  }
  const needCam3 = () => { if (F.cam3 < 0) fail("3D drawing needs a camera: call r.begin3d(camera) first"); return F.cam3; };
  const texCheck = (t) => { t = Number(t); if (!(t > 0 && t < R.textures.length) || !R.textures[t]) fail(`invalid texture handle ${t}`); return t; };
  const meshCheck = (m) => { m = Number(m); if (!(m > 0 && m < R.meshes.length)) fail(`invalid mesh handle ${m}`); return m; };
  const matCheck = (m) => { m = Number(m); if (!(m >= 0 && m < R.materials.length)) fail(`invalid material handle ${m}`); return m; };
  const gameSize = () => (G.virt ? [G.virt[0], G.virt[1]] : [G.size[0], G.size[1]]);
  const letterbox = () => {
    if (!G.virt) return [0, 0, 1];
    const [vw, vh] = G.virt;
    let s = Math.min(G.size[0] / vw, G.size[1] / vh);
    if (G.pixelArt) s = Math.max(1, Math.floor(s * G.scale)) / G.scale;
    return [(G.size[0] - vw * s) / 2, (G.size[1] - vh * s) / 2, s];
  };
  const setMouseLogical = (lx, ly) => {
    const [ox, oy, s] = letterbox();
    G.input.mouse = [(lx - ox) / s, (ly - oy) / s];
  };

  // ------------------------------------------------------------------ text (canvas 2D glyph atlas)
  const ATLAS = 1024;
  const T = { canvas: null, ctx: null, glyphs: new Map(), shelfX: 1, shelfY: 1, shelfH: 0, dirty: true, measureCtx: null };
  function textCtx() {
    if (T.ctx || !hasDom) return T.ctx;
    T.canvas = document.createElement("canvas");
    T.canvas.width = ATLAS; T.canvas.height = ATLAS;
    T.ctx = T.canvas.getContext("2d", { willReadFrequently: false });
    return T.ctx;
  }
  const fontCss = (font, px) => `${px}px ${R.fonts[font] ? R.fonts[font].family : R.fonts[0].family}`;
  function lineMetrics(font, px) {
    const ctx = textCtx();
    if (!ctx) return [px * 0.76, px * 1.164];
    ctx.font = fontCss(font, px);
    const m = ctx.measureText("Hg");
    const asc = m.fontBoundingBoxAscent || px * 0.76;
    const desc = m.fontBoundingBoxDescent || px * 0.24;
    return [asc, Math.max(asc + desc, px * 1.1)];
  }
  function glyph(font, ch, px) {
    const key = font + "|" + px + "|" + ch;
    let g = T.glyphs.get(key);
    if (g) return g;
    const ctx = textCtx();
    ctx.font = fontCss(font, px);
    const m = ctx.measureText(ch);
    const asc = Math.ceil(m.actualBoundingBoxAscent || px * 0.8), desc = Math.ceil(m.actualBoundingBoxDescent || px * 0.2);
    const left = Math.ceil(m.actualBoundingBoxLeft || 0), right = Math.ceil(m.actualBoundingBoxRight || m.width);
    const w = Math.max(0, left + right) + 2, h = Math.max(0, asc + desc) + 2;
    if (T.shelfX + w + 1 > ATLAS) { T.shelfX = 1; T.shelfY += T.shelfH + 1; T.shelfH = 0; }
    if (T.shelfY + h + 1 > ATLAS) { // full: start again
      ctx.clearRect(0, 0, ATLAS, ATLAS); T.glyphs.clear(); T.shelfX = 1; T.shelfY = 1; T.shelfH = 0;
    }
    const x = T.shelfX, y = T.shelfY;
    ctx.fillStyle = "#fff";
    ctx.textBaseline = "alphabetic";
    ctx.fillText(ch, x + 1 + left, y + 1 + asc);
    T.shelfX += w + 1; T.shelfH = Math.max(T.shelfH, h);
    T.dirty = true;
    g = { x, y, w, h, ox: -left - 1, oy: -asc - 1, adv: m.width, empty: ch.trim() === "" };
    T.glyphs.set(key, g);
    return g;
  }
  function measureText(font, s, size) {
    const ctx = textCtx();
    const lines = String(s).split("\n");
    if (!ctx) return [Math.max(...lines.map((l) => l.length)) * size * 0.55, size * 1.164 * lines.length];
    ctx.font = fontCss(font, size);
    const [, line] = lineMetrics(font, size);
    return [Math.max(...lines.map((l) => ctx.measureText(l).width)), line * lines.length];
  }

  // ------------------------------------------------------------------ WebGL2
  let gl = null, canvas = null, GL = null;
  const VS_QUAD = `#version 300 es
layout(location=0) in vec2 a_pos; layout(location=1) in vec2 a_size; layout(location=2) in vec2 a_origin; layout(location=3) in vec2 a_rk;
layout(location=4) in vec4 a_uv; layout(location=5) in vec4 a_color; layout(location=6) in float a_param;
uniform mat4 u_cam; uniform vec4 u_viewport;
out vec2 v_uv; out vec4 v_color; out vec2 v_local; flat out vec3 v_kind;
vec3 to_linear(vec3 c) { return mix(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, vec3(lessThanEqual(c, vec3(0.04045)))); }
void main() {
  vec2 corners[6] = vec2[6](vec2(0,0), vec2(1,0), vec2(0,1), vec2(0,1), vec2(1,0), vec2(1,1));
  vec2 c = corners[gl_VertexID];
  vec2 p = (c - a_origin) * a_size;
  float cs = cos(a_rk.x), sn = sin(a_rk.x);
  vec2 w = a_pos + vec2(p.x * cs - p.y * sn, p.x * sn + p.y * cs);
  gl_Position = u_cam * vec4(w, 0.0, 1.0);
  gl_Position.z = gl_Position.z * 2.0 - gl_Position.w;
  gl_Position.y = -gl_Position.y;
  v_uv = mix(a_uv.xy, a_uv.zw, c);
  v_color = vec4(to_linear(a_color.rgb), a_color.a);
  v_local = c * 2.0 - 1.0;
  float px = length((u_cam * vec4(a_size.x * 0.5, 0.0, 0.0, 0.0)).xy) * u_viewport.x * 0.5;
  v_kind = vec3(a_rk.y, a_param, max(px, 0.5));
}`;
  const VS_TRI = `#version 300 es
layout(location=0) in vec2 a_pos; layout(location=1) in vec2 a_uv; layout(location=2) in vec4 a_color;
uniform mat4 u_cam; uniform vec4 u_viewport;
out vec2 v_uv; out vec4 v_color; out vec2 v_local; flat out vec3 v_kind;
vec3 to_linear(vec3 c) { return mix(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, vec3(lessThanEqual(c, vec3(0.04045)))); }
void main() {
  gl_Position = u_cam * vec4(a_pos, 0.0, 1.0);
  gl_Position.z = gl_Position.z * 2.0 - gl_Position.w;
  gl_Position.y = -gl_Position.y;
  v_uv = a_uv; v_color = vec4(to_linear(a_color.rgb), a_color.a); v_local = vec2(0.0); v_kind = vec3(0.0, 0.0, 1.0);
}`;
  const FS_2D = `#version 300 es
precision highp float;
uniform sampler2D u_tex;
in vec2 v_uv; in vec4 v_color; in vec2 v_local; flat in vec3 v_kind;
out vec4 o;
void main() {
  if (v_kind.x < 0.5) { o = texture(u_tex, v_uv) * v_color; return; }
  float d = length(v_local);
  float a = clamp((1.0 - d) * v_kind.z, 0.0, 1.0);
  if (v_kind.x > 1.5) a *= clamp((d - v_kind.y) * v_kind.z, 0.0, 1.0);
  o = vec4(v_color.rgb, v_color.a * a);
}`;
  const MESH_COMMON = `
uniform mat4 u_view_proj; uniform mat4 u_inv_view_proj; uniform mat4 u_light_vp;
uniform vec4 u_cam_pos; uniform vec4 u_ambient; uniform vec4 u_counts;
uniform vec4 u_sky_top; uniform vec4 u_sky_horizon; uniform vec4 u_sky_bottom;
uniform vec4 u_dir_dir[4]; uniform vec4 u_dir_color[4]; uniform vec4 u_pt_pos[16]; uniform vec4 u_pt_color[16];
uniform vec4 u_color; uniform vec4 u_emissive; uniform vec4 u_params; uniform vec4 u_uv;`;
  const VS_MESH = (skinned) => `#version 300 es
precision highp float;
${MESH_COMMON}
layout(location=0) in vec3 a_pos; layout(location=1) in vec3 a_normal; layout(location=2) in vec2 a_uv;
layout(location=3) in vec4 m0; layout(location=4) in vec4 m1; layout(location=5) in vec4 m2; layout(location=6) in vec4 m3;
layout(location=7) in vec4 n0; layout(location=8) in vec4 n1; layout(location=9) in vec4 n2; layout(location=10) in vec4 a_tint;
${skinned ? "layout(location=11) in vec4 a_joints; layout(location=12) in vec4 a_weights; uniform highp sampler2D u_joints;\nmat4 joint(float j) { int r = int(j); return mat4(texelFetch(u_joints, ivec2(0, r), 0), texelFetch(u_joints, ivec2(1, r), 0), texelFetch(u_joints, ivec2(2, r), 0), texelFetch(u_joints, ivec2(3, r), 0)); }" : ""}
out vec3 v_world; out vec3 v_normal; out vec2 v_uv; out vec4 v_tint;
void main() {
  mat4 model = mat4(m0, m1, m2, m3);
  vec4 p = vec4(a_pos, 1.0); vec3 nrm = a_normal;
  ${skinned ? "mat4 sk = joint(a_joints.x) * a_weights.x + joint(a_joints.y) * a_weights.y + joint(a_joints.z) * a_weights.z + joint(a_joints.w) * a_weights.w; p = sk * p; nrm = (sk * vec4(nrm, 0.0)).xyz;" : ""}
  vec4 w = model * p;
  v_world = w.xyz;
  v_normal = mat3(n0.xyz, n1.xyz, n2.xyz) * nrm;
  v_uv = a_uv * u_uv.xy + u_uv.zw;
  v_tint = a_tint;
  gl_Position = u_view_proj * w;
  gl_Position.z = gl_Position.z * 2.0 - gl_Position.w;
  gl_Position.y = -gl_Position.y;
}`;
  const FS_MESH = `#version 300 es
precision highp float;
precision highp sampler2DShadow;
${MESH_COMMON}
uniform sampler2D u_tex; uniform sampler2DShadow u_shadow; uniform float u_wire;
in vec3 v_world; in vec3 v_normal; in vec2 v_uv; in vec4 v_tint;
out vec4 o;
const float PI = 3.14159265;
float shadow_factor(vec3 world, vec3 n, vec3 l) {
  float texel = u_counts.w;
  vec4 p = u_light_vp * vec4(world + n * (texel * 40.0), 1.0);
  vec3 ndc = p.xyz / p.w;
  vec2 uv = vec2(ndc.x * 0.5 + 0.5, ndc.y * 0.5 + 0.5);
  float bias = max(0.0015 * (1.0 - dot(n, l)), 0.0004);
  float depth = ndc.z - bias;
  float sum = 0.0;
  for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++) sum += texture(u_shadow, vec3(uv + vec2(float(x), float(y)) * texel, depth));
  bool inside = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && ndc.z <= 1.0;
  return inside ? sum / 9.0 : 1.0;
}
vec3 brdf(vec3 n, vec3 v, vec3 l, vec3 albedo, float metallic, float rough) {
  vec3 h = normalize(v + l);
  float ndl = max(dot(n, l), 0.0), ndv = max(dot(n, v), 1e-4), ndh = max(dot(n, h), 0.0), vdh = max(dot(v, h), 0.0);
  float a = rough * rough, a2 = a * a;
  float dd = ndh * ndh * (a2 - 1.0) + 1.0;
  float d = a2 / (PI * dd * dd);
  float k = (rough + 1.0) * (rough + 1.0) / 8.0;
  float g = (ndv / (ndv * (1.0 - k) + k)) * (ndl / (ndl * (1.0 - k) + k));
  vec3 f0 = mix(vec3(0.04), albedo, metallic);
  vec3 f = f0 + (vec3(1.0) - f0) * pow(1.0 - vdh, 5.0);
  vec3 spec = d * g * f / max(4.0 * ndv * ndl, 1e-4);
  vec3 kd = (vec3(1.0) - f) * (1.0 - metallic);
  return (kd * albedo / PI + spec) * ndl * PI;
}
void main() {
  if (u_wire > 0.5) { o = u_color * v_tint; return; }
  vec4 albedo = u_color * v_tint;
  if (u_params.w > 0.5) albedo *= texture(u_tex, v_uv);
  vec3 n = normalize(v_normal);
  if (!gl_FrontFacing) n = -n;
  vec4 c;
  if (u_params.z > 0.5) {
    c = vec4(albedo.rgb + u_emissive.rgb, albedo.a);
  } else {
    vec3 v = normalize(u_cam_pos.xyz - v_world);
    float metallic = u_params.x, rough = u_params.y;
    vec3 col = u_ambient.rgb * albedo.rgb * (0.75 + 0.25 * n.y) * (1.0 - 0.5 * metallic);
    int nd = int(u_counts.x);
    for (int i = 0; i < 4; i++) {
      if (i >= nd) break;
      vec3 l = -normalize(u_dir_dir[i].xyz);
      float sh = 1.0;
      if (u_dir_dir[i].w > 0.5 && u_counts.z > 0.5) sh = shadow_factor(v_world, n, l);
      col += brdf(n, v, l, albedo.rgb, metallic, rough) * u_dir_color[i].rgb * sh;
    }
    int np = int(u_counts.y);
    for (int i = 0; i < 16; i++) {
      if (i >= np) break;
      vec3 d = u_pt_pos[i].xyz - v_world;
      float dist = length(d), range = u_pt_pos[i].w;
      vec3 l = d / max(dist, 1e-4);
      float fall = clamp(1.0 - pow(dist / range, 4.0), 0.0, 1.0);
      float att = fall * fall / (1.0 + dist * dist);
      col += brdf(n, v, l, albedo.rgb, metallic, rough) * u_pt_color[i].rgb * att;
    }
    c = vec4(col + u_emissive.rgb, albedo.a);
  }
  if (c.a <= 0.003) discard;
  o = c;
}`;
  const VS_SHADOW = (skinned) => `#version 300 es
precision highp float;
uniform mat4 u_light_vp;
layout(location=0) in vec3 a_pos;
layout(location=3) in vec4 m0; layout(location=4) in vec4 m1; layout(location=5) in vec4 m2; layout(location=6) in vec4 m3;
${skinned ? "layout(location=11) in vec4 a_joints; layout(location=12) in vec4 a_weights; uniform highp sampler2D u_joints;\nmat4 joint(float j) { int r = int(j); return mat4(texelFetch(u_joints, ivec2(0, r), 0), texelFetch(u_joints, ivec2(1, r), 0), texelFetch(u_joints, ivec2(2, r), 0), texelFetch(u_joints, ivec2(3, r), 0)); }" : ""}
void main() {
  vec4 p = vec4(a_pos, 1.0);
  ${skinned ? "p = (joint(a_joints.x) * a_weights.x + joint(a_joints.y) * a_weights.y + joint(a_joints.z) * a_weights.z + joint(a_joints.w) * a_weights.w) * p;" : ""}
  gl_Position = u_light_vp * mat4(m0, m1, m2, m3) * p;
  gl_Position.z = gl_Position.z * 2.0 - gl_Position.w;
}`;
  const FS_EMPTY = `#version 300 es
precision highp float; out vec4 o; void main() { o = vec4(1.0); }`;
  const VS_LINE = `#version 300 es
precision highp float;
uniform mat4 u_view_proj;
layout(location=0) in vec3 a_pos; layout(location=1) in vec4 a_color;
out vec4 v_color;
vec3 to_linear(vec3 c) { return mix(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, vec3(lessThanEqual(c, vec3(0.04045)))); }
void main() { gl_Position = u_view_proj * vec4(a_pos, 1.0); gl_Position.z = gl_Position.z * 2.0 - gl_Position.w; gl_Position.y = -gl_Position.y; v_color = vec4(to_linear(a_color.rgb), a_color.a); }`;
  const FS_COLOR = `#version 300 es
precision highp float; in vec4 v_color; out vec4 o; void main() { o = v_color; }`;
  const VS_FULL = `#version 300 es
uniform float u_flip;
out vec2 v_ndc; out vec2 v_uv;
void main() { float x = float((gl_VertexID << 1) & 2), y = float(gl_VertexID & 2); v_ndc = vec2(x * 2.0 - 1.0, y * 2.0 - 1.0); v_uv = vec2(x, y); gl_Position = vec4(v_ndc.x, v_ndc.y * u_flip, 1.0, 1.0); }`;
  const FS_SKY = `#version 300 es
precision highp float;
uniform mat4 u_inv_view_proj; uniform vec4 u_sky_top; uniform vec4 u_sky_horizon; uniform vec4 u_sky_bottom;
in vec2 v_ndc; out vec4 o;
void main() {
  vec4 far = u_inv_view_proj * vec4(v_ndc, 1.0, 1.0), near = u_inv_view_proj * vec4(v_ndc, 0.0, 1.0);
  vec3 dir = normalize(far.xyz / far.w - near.xyz / near.w);
  float up = dir.y;
  vec4 c = mix(u_sky_horizon, u_sky_top, pow(clamp(up, 0.0, 1.0), 0.6));
  if (up < 0.0) c = mix(u_sky_horizon, u_sky_bottom, pow(clamp(-up, 0.0, 1.0), 0.5));
  o = vec4(c.rgb, 1.0);
}`;
  const FS_BLIT = `#version 300 es
precision highp float;
uniform sampler2D u_tex; in vec2 v_uv; out vec4 o;
vec3 to_srgb(vec3 c) { return mix(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, vec3(lessThanEqual(c, vec3(0.0031308)))); }
void main() { vec4 c = texture(u_tex, vec2(v_uv.x, 1.0 - v_uv.y)); o = vec4(to_srgb(c.rgb), 1.0); }`;

  function program(vs, fs) {
    const mk = (type, src) => {
      const s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error("shader: " + gl.getShaderInfoLog(s) + "\n" + src.split("\n").map((l, i) => i + 1 + ": " + l).join("\n"));
      return s;
    };
    const p = gl.createProgram();
    gl.attachShader(p, mk(gl.VERTEX_SHADER, vs));
    gl.attachShader(p, mk(gl.FRAGMENT_SHADER, fs));
    gl.linkProgram(p);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error("program: " + gl.getProgramInfoLog(p));
    const u = {};
    const n = gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS);
    for (let i = 0; i < n; i++) {
      const info = gl.getActiveUniform(p, i);
      const name = info.name.replace(/\[0\]$/, "");
      u[name] = gl.getUniformLocation(p, info.name);
    }
    return { p, u };
  }

  function initGL() {
    const ctxOpts = { antialias: false, alpha: false, depth: false, stencil: false, premultipliedAlpha: false, preserveDrawingBuffer: true, powerPreference: "high-performance" };
    gl = canvas.getContext("webgl2", ctxOpts);
    if (!gl) return false;
    gl.getExtension("EXT_color_buffer_float");
    GL = {
      quad: program(VS_QUAD, FS_2D), tri: program(VS_TRI, FS_2D), mesh: program(VS_MESH(false), FS_MESH), skin: program(VS_MESH(true), FS_MESH),
      shadow: program(VS_SHADOW(false), FS_EMPTY), shadowSkin: program(VS_SHADOW(true), FS_EMPTY), line: program(VS_LINE, FS_COLOR), sky: program(VS_FULL, FS_SKY), blit: program(VS_FULL, FS_BLIT),
      vao: gl.createVertexArray(), vbQuads: gl.createBuffer(), vbTris: gl.createBuffer(), vbLines: gl.createBuffer(), vbInst: gl.createBuffer(),
      jointTex: gl.createTexture(), main: null, shadowTex: null, shadowFbo: null, maxSamples: gl.getParameter(gl.MAX_SAMPLES) || 0,
    };
    gl.bindTexture(gl.TEXTURE_2D, GL.jointTex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA32F, 4, 64, 0, gl.RGBA, gl.FLOAT, null);
    // shadow map
    GL.shadowTex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, GL.shadowTex);
    gl.texStorage2D(gl.TEXTURE_2D, 1, gl.DEPTH_COMPONENT32F, 2048, 2048);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_COMPARE_MODE, gl.COMPARE_REF_TO_TEXTURE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_COMPARE_FUNC, gl.LEQUAL);
    GL.shadowFbo = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, GL.shadowFbo);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.TEXTURE_2D, GL.shadowTex, 0);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    return true;
  }

  function glTexture(id) {
    const t = R.textures[id];
    if (!t) return null;
    if (!t.gl) {
      t.gl = gl.createTexture();
      t.glVersion = -1;
    }
    if (t.glVersion !== t.version) {
      gl.bindTexture(gl.TEXTURE_2D, t.gl);
      gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
      gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
      gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE);
      if (t.atlas) {
        textCtx();
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, gl.RGBA, gl.UNSIGNED_BYTE, T.canvas);
        T.dirty = false;
      } else if (t.isTarget) {
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, t.w, t.h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
      } else if (t.bmp) {
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, gl.RGBA, gl.UNSIGNED_BYTE, t.bmp);
      } else {
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, t.w, t.h, 0, gl.RGBA, gl.UNSIGNED_BYTE, t.pixels || new Uint8Array(t.w * t.h * 4));
      }
      t.glVersion = t.version;
      t.glFilter = null;
    }
    if (t.atlas && T.dirty) {
      gl.bindTexture(gl.TEXTURE_2D, t.gl);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, gl.RGBA, gl.UNSIGNED_BYTE, T.canvas);
      T.dirty = false;
    }
    return t;
  }
  function bindTex(unit, id, repeat) {
    const t = glTexture(id);
    gl.activeTexture(gl.TEXTURE0 + unit);
    gl.bindTexture(gl.TEXTURE_2D, t.gl);
    const filt = t.nearest ? gl.NEAREST : gl.LINEAR;
    const wrap = repeat ? gl.REPEAT : gl.CLAMP_TO_EDGE;
    const key = filt + ":" + wrap;
    if (t.glFilter !== key) {
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filt);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filt);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, wrap);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, wrap);
      t.glFilter = key;
    }
  }
  function targetFbo(id) {
    const t = R.textures[id];
    glTexture(id);
    if (!t.fbo || t.fboW !== t.w || t.fboH !== t.h) {
      t.fbo = gl.createFramebuffer();
      t.depth = gl.createRenderbuffer();
      gl.bindRenderbuffer(gl.RENDERBUFFER, t.depth);
      gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT24, t.w, t.h);
      gl.bindFramebuffer(gl.FRAMEBUFFER, t.fbo);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t.gl, 0);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, t.depth);
      t.fboW = t.w; t.fboH = t.h;
    }
    return t.fbo;
  }
  function glMesh(id) {
    const m = R.meshes[id];
    if (m.glVersion === m.version) return m;
    if (!m.vb) { m.vb = gl.createBuffer(); m.ib = gl.createBuffer(); }
    gl.bindBuffer(gl.ARRAY_BUFFER, m.vb);
    gl.bufferData(gl.ARRAY_BUFFER, m.verts, gl.STATIC_DRAW);
    gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, m.ib);
    gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, m.idx.length ? m.idx : new Uint32Array(3), gl.STATIC_DRAW);
    if (m.skin) {
      if (!m.sb) m.sb = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, m.sb);
      gl.bufferData(gl.ARRAY_BUFFER, m.skin, gl.STATIC_DRAW);
    }
    m.eb = null;
    m.glVersion = m.version;
    return m;
  }
  function meshEdges(m) {
    if (m.eb) return m.eb;
    const set = new Set(), out = [];
    const v = m.verts, key = (i) => `${Math.round(v[i * 8] * 1e4)},${Math.round(v[i * 8 + 1] * 1e4)},${Math.round(v[i * 8 + 2] * 1e4)}`;
    for (let t = 0; t + 2 < m.idx.length; t += 3) {
      for (const [a, b] of [[m.idx[t], m.idx[t + 1]], [m.idx[t + 1], m.idx[t + 2]], [m.idx[t + 2], m.idx[t]]]) {
        let ka = key(a), kb = key(b);
        const k = ka < kb ? ka + "|" + kb : kb + "|" + ka;
        if (!set.has(k)) { set.add(k); out.push(a, b); }
      }
    }
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, buf);
    gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint32Array(out.length ? out : [0, 0]), gl.STATIC_DRAW);
    m.eb = { buf, n: out.length };
    return m.eb;
  }

  // the screen's offscreen image: sRGB colour (+ MSAA) and depth, at the game's pixel size
  function ensureMain(w, h) {
    const samples = G.msaa >= 4 && GL.maxSamples >= 4 ? 4 : 0;
    const m = GL.main;
    if (m && m.w === w && m.h === h && m.samples === samples) return m;
    const tex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.texStorage2D(gl.TEXTURE_2D, 1, gl.SRGB8_ALPHA8, w, h);
    const res = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, res);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
    const n = { w, h, samples, tex, res, fbo: res, color: null };
    const depth = gl.createRenderbuffer();
    gl.bindRenderbuffer(gl.RENDERBUFFER, depth);
    if (samples) {
      n.fbo = gl.createFramebuffer();
      n.color = gl.createRenderbuffer();
      gl.bindRenderbuffer(gl.RENDERBUFFER, n.color);
      gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, gl.SRGB8_ALPHA8, w, h);
      gl.bindRenderbuffer(gl.RENDERBUFFER, depth);
      gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, gl.DEPTH_COMPONENT24, w, h);
      gl.bindFramebuffer(gl.FRAMEBUFFER, n.fbo);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, n.color);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, depth);
    } else {
      gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT24, w, h);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, depth);
    }
    GL.main = n;
    return n;
  }

  function setBlend(mode) {
    if (mode === 3) { gl.disable(gl.BLEND); return; }
    gl.enable(gl.BLEND);
    if (mode === 1) gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    else if (mode === 2) gl.blendFuncSeparate(gl.DST_COLOR, gl.ZERO, gl.ZERO, gl.ONE);
    else gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  }

  const instData = { f: new Float32Array(32 * 256), n: 0 };
  function pushInst(m, tint) {
    if ((instData.n + 1) * 32 > instData.f.length) { const nf = new Float32Array(instData.f.length * 2); nf.set(instData.f); instData.f = nf; }
    const o = instData.n * 32, f = instData.f;
    for (let i = 0; i < 16; i++) f[o + i] = m[i];
    const nm = M.normal(m);
    for (let i = 0; i < 12; i++) f[o + 16 + i] = nm[i];
    f[o + 28] = tint[0]; f[o + 29] = tint[1]; f[o + 30] = tint[2]; f[o + 31] = tint[3];
    return instData.n++;
  }
  function bindMeshAttrs(m, at, skinned, inst = true) {
    gl.bindBuffer(gl.ARRAY_BUFFER, m.vb);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 32, 0); gl.vertexAttribDivisor(0, 0);
    gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 32, 12); gl.vertexAttribDivisor(1, 0);
    gl.enableVertexAttribArray(2); gl.vertexAttribPointer(2, 2, gl.FLOAT, false, 32, 24); gl.vertexAttribDivisor(2, 0);
    if (inst) {
      gl.bindBuffer(gl.ARRAY_BUFFER, GL.vbInst);
      for (let k = 0; k < 8; k++) {
        gl.enableVertexAttribArray(3 + k);
        gl.vertexAttribPointer(3 + k, 4, gl.FLOAT, false, 128, at * 128 + k * 16);
        gl.vertexAttribDivisor(3 + k, 1);
      }
    }
    if (skinned) {
      gl.bindBuffer(gl.ARRAY_BUFFER, m.sb);
      gl.enableVertexAttribArray(11); gl.vertexAttribPointer(11, 4, gl.FLOAT, false, 32, 0); gl.vertexAttribDivisor(11, 0);
      gl.enableVertexAttribArray(12); gl.vertexAttribPointer(12, 4, gl.FLOAT, false, 32, 16); gl.vertexAttribDivisor(12, 0);
    } else {
      gl.disableVertexAttribArray(11); gl.disableVertexAttribArray(12);
    }
    gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, m.ib);
  }
  function disableAttrs() { for (let k = 0; k < 13; k++) { gl.disableVertexAttribArray(k); gl.vertexAttribDivisor(k, 0); } }
  function uploadJoints(js, jn) {
    const data = new Float32Array(64 * 16);
    for (let j = 0; j < jn; j++) data.set(F.joints[js + j], j * 16);
    gl.activeTexture(gl.TEXTURE2);
    gl.bindTexture(gl.TEXTURE_2D, GL.jointTex);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 4, 64, gl.RGBA, gl.FLOAT, data);
  }

  function render() {
    const st = { draw_calls: 0, quads: F.quads.n, triangles: 0, meshes: F.models.length + F.skinned.length, commands: F.cmds.length, passes: 0 };
    const [gw, gh] = gameSize();
    const k = G.scale;
    const mainW = G.virt ? G.virt[0] : Math.max(1, Math.round(G.size[0] * k));
    const mainH = G.virt ? G.virt[1] : Math.max(1, Math.round(G.size[1] * k));
    const main = ensureMain(mainW, mainH);
    // order: by target (render targets first, in first-use order), then layer, then call order
    const rank = (t) => (t === 0 ? 1e9 : F.targets.indexOf(t) < 0 ? 1e9 - 1 : F.targets.indexOf(t));
    const order = F.cmds.slice().sort((a, b) => rank(a.target) - rank(b.target) || a.layer - b.layer || a.i - b.i);
    const targets = F.targets.filter((t) => t !== 0).sort((a, b) => rank(a) - rank(b));
    targets.push(0);
    // shadow light
    const sl = F.dirs.find((d) => d.shadows);
    let lightVP = M.I();
    const shadows = !!sl && F.cams3.length > 0;
    if (shadows) {
      const ext = F.shadowExtent > 0 ? F.shadowExtent : 15;
      const c = F.cams3[0], f = c.target, d = sl.dir;
      const eye = [f[0] - d[0] * ext * 2, f[1] - d[1] * ext * 2, f[2] - d[2] * ext * 2];
      const up = Math.abs(d[1]) > 0.95 ? [0, 0, 1] : [0, 1, 0];
      let vp = M.mul(M.ortho(-ext, ext, -ext, ext, 0.05, ext * 4), M.lookAt(eye, f, up));
      const o = M.tp(vp, [0, 0, 0]);
      const texel = 2 / 2048;
      vp[12] -= o[0] - Math.round(o[0] / texel) * texel;
      vp[13] -= o[1] - Math.round(o[1] / texel) * texel;
      lightVP = vp;
    }
    // ---- build per-target op lists
    instData.n = 0;
    const passes = [];
    const shadowOps = [];
    for (const t of targets) {
      const tsize = t === 0 ? [gw, gh] : [R.textures[t].w, R.textures[t].h];
      const cl = F.clears.find((c) => c[0] === t);
      const cmds = order.filter((c) => c.target === t);
      const ops = [];
      let i = 0;
      while (i < cmds.length) {
        const c = cmds[i];
        if (c.kind === "quads" || c.kind === "tris") {
          const last = ops[ops.length - 1];
          if (last && last.kind === c.kind && last.tex === c.a && last.cam === c.cam && last.blend === c.blend && last.end === c.start) { last.end = c.end; i++; continue; }
          ops.push({ kind: c.kind, tex: R.textures[c.a] ? c.a : TEX_WHITE, cam: c.cam, blend: c.blend, start: c.start, end: c.end, tsize, t });
          i++;
          continue;
        }
        // a run of 3D commands with the same layer
        let j = i;
        while (j < cmds.length && cmds[j].layer === c.layer && !(cmds[j].kind === "quads" || cmds[j].kind === "tris")) j++;
        const run = cmds.slice(i, j);
        for (const s of run.filter((x) => x.kind === "sky")) ops.push({ kind: "sky", cam: s.cam, tsize });
        const opaque = [], transparent = [], wires = [], late = [];
        for (const s of run) {
          if (s.kind === "mesh") {
            const mi = R.materials[s.b];
            if (mi.color[3] < 0.999 || s.blend === 1 || s.blend === 2) {
              const eye = F.cams3[s.cam].eye;
              for (let q = s.start; q < s.end; q++) {
                const m = F.models[q].m;
                const d = [m[12] - eye[0], m[13] - eye[1], m[14] - eye[2]];
                transparent.push({ d: M.dot(d, d), mesh: s.a, mat: s.b, cam: s.cam, q, blend: s.blend });
              }
            } else opaque.push(s);
          }
        }
        opaque.sort((a, b) => R.materials[a.b].shader - R.materials[b.b].shader || a.b - b.b || a.a - b.a || a.cam - b.cam);
        for (const s of opaque) {
          const mi = R.materials[s.b];
          const start = instData.n;
          for (let q = s.start; q < s.end; q++) pushInst(F.models[q].m, F.models[q].tint);
          const end = instData.n;
          if (mi.wire) { wires.push({ kind: "wire", mesh: s.a, mat: s.b, cam: s.cam, start, end, tsize }); continue; }
          if (mi.shadows) shadowOps.push({ mesh: s.a, start, end });
          const last = ops[ops.length - 1];
          if (last && last.kind === "mesh" && last.mesh === s.a && last.mat === s.b && last.cam === s.cam && last.end === start) { last.end = end; continue; }
          ops.push({ kind: "mesh", mesh: s.a, mat: s.b, cam: s.cam, start, end, tsize, blend: 3 });
        }
        for (const s of run.filter((x) => x.kind === "skinned")) {
          const mi = R.materials[s.b];
          for (let q = s.start; q < s.end; q++) {
            const e = F.skinned[q];
            const at = pushInst(e.m, e.tint);
            const op = { kind: "skinned", mesh: s.a, mat: s.b, cam: s.cam, start: at, end: at + 1, js: e.js, jn: e.jn, tsize, blend: mi.color[3] < 0.999 ? 0 : 3 };
            if (mi.color[3] < 0.999) late.push(op);
            else { ops.push(op); if (mi.shadows) shadowOps.push({ mesh: s.a, start: at, end: at + 1, js: e.js, jn: e.jn }); }
          }
        }
        for (const s of run.filter((x) => x.kind === "lines")) ops.push({ kind: "lines", cam: s.cam, start: s.start, end: s.end, tsize });
        ops.push(...wires, ...late);
        transparent.sort((a, b) => b.d - a.d);
        for (const tr of transparent) {
          const at = pushInst(F.models[tr.q].m, F.models[tr.q].tint);
          ops.push({ kind: "mesh", mesh: tr.mesh, mat: tr.mat, cam: tr.cam, start: at, end: at + 1, tsize, blend: tr.blend === 3 ? 0 : tr.blend, transparent: true });
        }
        i = j;
      }
      passes.push({ t, clear: cl ? cl[1] : null, ops, tsize });
    }
    // ---- uploads
    gl.bindVertexArray(GL.vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, GL.vbQuads);
    gl.bufferData(gl.ARRAY_BUFFER, F.quads.b.subarray(0, F.quads.n * 56), gl.STREAM_DRAW);
    gl.bindBuffer(gl.ARRAY_BUFFER, GL.vbTris);
    gl.bufferData(gl.ARRAY_BUFFER, F.tris.b.subarray(0, F.tris.n * 20), gl.STREAM_DRAW);
    gl.bindBuffer(gl.ARRAY_BUFFER, GL.vbLines);
    gl.bufferData(gl.ARRAY_BUFFER, F.lines.b.subarray(0, F.lines.n * 16), gl.STREAM_DRAW);
    gl.bindBuffer(gl.ARRAY_BUFFER, GL.vbInst);
    gl.bufferData(gl.ARRAY_BUFFER, instData.f.subarray(0, instData.n * 32), gl.STREAM_DRAW);
    for (const p of passes) for (const op of p.ops) if (op.mesh) glMesh(op.mesh);
    // ---- shadow pass
    if (shadows && shadowOps.length) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, GL.shadowFbo);
      gl.viewport(0, 0, 2048, 2048);
      gl.depthMask(true);
      gl.clear(gl.DEPTH_BUFFER_BIT);
      gl.enable(gl.DEPTH_TEST); gl.depthFunc(gl.LEQUAL);
      gl.disable(gl.CULL_FACE); gl.disable(gl.BLEND);
      gl.enable(gl.POLYGON_OFFSET_FILL); gl.polygonOffset(2, 2);
      for (const s of shadowOps) {
        const m = glMesh(s.mesh);
        const skinned = s.js !== undefined && m.skin;
        const P = skinned ? GL.shadowSkin : GL.shadow;
        gl.useProgram(P.p);
        gl.uniformMatrix4fv(P.u.u_light_vp, false, lightVP);
        if (skinned) { uploadJoints(s.js, s.jn); gl.uniform1i(P.u.u_joints, 2); }
        bindMeshAttrs(m, s.start, skinned);
        gl.drawElementsInstanced(gl.TRIANGLES, m.idx.length, gl.UNSIGNED_INT, 0, s.end - s.start);
        st.draw_calls++;
      }
      gl.disable(gl.POLYGON_OFFSET_FILL);
      disableAttrs();
      st.passes++;
    }
    // ---- target and screen passes
    for (const pass of passes) {
      let w, h;
      if (pass.t === 0) { gl.bindFramebuffer(gl.FRAMEBUFFER, main.fbo); w = main.w; h = main.h; }
      else { gl.bindFramebuffer(gl.FRAMEBUFFER, targetFbo(pass.t)); w = R.textures[pass.t].w; h = R.textures[pass.t].h; }
      gl.viewport(0, 0, w, h);
      gl.depthMask(true);
      gl.clearDepth(1);
      if (pass.clear) gl.clearColor(pass.clear[0], pass.clear[1], pass.clear[2], pass.clear[3]);
      else gl.clearColor(0, 0, 0, 1);
      gl.clear((pass.clear || pass.t === 0 ? gl.COLOR_BUFFER_BIT : 0) | gl.DEPTH_BUFFER_BIT);
      st.passes++;
      for (const op of pass.ops) drawOp(op, w, h, lightVP, shadows, st);
      disableAttrs();
    }
    // ---- resolve MSAA, then the screen image -> canvas (letterboxed, sRGB encoded)
    if (main.samples) {
      gl.bindFramebuffer(gl.READ_FRAMEBUFFER, main.fbo);
      gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, main.res);
      gl.blitFramebuffer(0, 0, main.w, main.h, 0, 0, main.w, main.h, gl.COLOR_BUFFER_BIT, gl.NEAREST);
    }
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    const cw = canvas.width, ch = canvas.height;
    gl.viewport(0, 0, cw, ch);
    gl.disable(gl.DEPTH_TEST); gl.disable(gl.BLEND); gl.disable(gl.CULL_FACE);
    gl.clearColor(0, 0, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    const [ox, oy, s] = letterbox();
    const x = Math.max(0, ox * k), y = Math.max(0, oy * k);
    const bw = Math.min(main.w * (G.virt ? s * k : 1), cw - x), bh = Math.min(main.h * (G.virt ? s * k : 1), ch - y);
    gl.viewport(Math.round(x), Math.round(ch - y - bh), Math.round(bw), Math.round(bh));
    gl.useProgram(GL.blit.p);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, main.tex);
    const nearest = G.pixelArt;
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, nearest ? gl.NEAREST : gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, nearest ? gl.NEAREST : gl.LINEAR);
    gl.uniform1i(GL.blit.u.u_tex, 0);
    gl.uniform1f(GL.blit.u.u_flip, 1);
    // the image was drawn y-down into a GL texture (row 0 = bottom), so v is flipped: draw as is
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    st.draw_calls++;
    st.passes++;
    return st;
  }

  function sceneUniforms(P, cam, tsize, lightVP, shadows) {
    const c = F.cams3[cam];
    const vp = cam3ViewProj(c, tsize[0] / tsize[1]);
    gl.uniformMatrix4fv(P.u.u_view_proj, false, vp);
    if (P.u.u_inv_view_proj) gl.uniformMatrix4fv(P.u.u_inv_view_proj, false, M.inverse(vp));
    if (P.u.u_light_vp) gl.uniformMatrix4fv(P.u.u_light_vp, false, lightVP);
    if (P.u.u_cam_pos) gl.uniform4f(P.u.u_cam_pos, c.eye[0], c.eye[1], c.eye[2], G.time);
    if (P.u.u_ambient) gl.uniform4f(P.u.u_ambient, F.ambient[0], F.ambient[1], F.ambient[2], 0);
    if (P.u.u_counts) gl.uniform4f(P.u.u_counts, F.dirs.length, F.points.length, shadows ? 1 : 0, 1 / 2048);
    if (P.u.u_sky_top) { gl.uniform4fv(P.u.u_sky_top, c.sky[0]); gl.uniform4fv(P.u.u_sky_horizon, c.sky[1]); gl.uniform4fv(P.u.u_sky_bottom, c.sky[2]); }
    if (P.u.u_dir_dir) {
      const dd = new Float32Array(16), dc = new Float32Array(16);
      F.dirs.forEach((d, i) => { dd.set([d.dir[0], d.dir[1], d.dir[2], d.shadows ? 1 : 0], i * 4); dc.set([d.color[0], d.color[1], d.color[2], 0], i * 4); });
      gl.uniform4fv(P.u.u_dir_dir, dd); gl.uniform4fv(P.u.u_dir_color, dc);
      const pp = new Float32Array(64), pc = new Float32Array(64);
      for (let i = 0; i < 16; i++) pp[i * 4 + 3] = 1;
      F.points.forEach((p, i) => { pp.set([p.pos[0], p.pos[1], p.pos[2], p.range], i * 4); pc.set([p.color[0], p.color[1], p.color[2], 0], i * 4); });
      gl.uniform4fv(P.u.u_pt_pos, pp); gl.uniform4fv(P.u.u_pt_color, pc);
    }
  }
  function materialUniforms(P, mat) {
    const m = R.materials[mat];
    const hasTex = m.tex !== 0 && R.textures[m.tex];
    gl.uniform4fv(P.u.u_color, m.color);
    gl.uniform4f(P.u.u_emissive, m.emissive[0], m.emissive[1], m.emissive[2], 0);
    gl.uniform4f(P.u.u_params, m.metallic, m.roughness, m.unlit ? 1 : 0, hasTex ? 1 : 0);
    gl.uniform4fv(P.u.u_uv, m.uv);
    bindTex(0, hasTex ? m.tex : TEX_WHITE, true);
    gl.uniform1i(P.u.u_tex, 0);
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, GL.shadowTex);
    gl.uniform1i(P.u.u_shadow, 1);
  }

  function drawOp(op, w, h, lightVP, shadows, st) {
    if (op.kind === "quads" || op.kind === "tris") {
      const P = op.kind === "quads" ? GL.quad : GL.tri;
      gl.useProgram(P.p);
      gl.disable(gl.DEPTH_TEST); gl.disable(gl.CULL_FACE);
      gl.depthMask(false);
      setBlend(op.blend);
      gl.uniformMatrix4fv(P.u.u_cam, false, cam2Matrix(F.cams2[op.cam], op.tsize[0], op.tsize[1], G.pixelArt));
      gl.uniform4f(P.u.u_viewport, w, h, 0, 0);
      bindTex(0, op.tex, false);
      gl.uniform1i(P.u.u_tex, 0);
      if (op.kind === "quads") {
        gl.bindBuffer(gl.ARRAY_BUFFER, GL.vbQuads);
        const at = (loc, n, type, norm, off) => { gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, n, type, norm, 56, op.start * 56 + off); gl.vertexAttribDivisor(loc, 1); };
        at(0, 2, gl.FLOAT, false, 0); at(1, 2, gl.FLOAT, false, 8); at(2, 2, gl.FLOAT, false, 16); at(3, 2, gl.FLOAT, false, 24);
        at(4, 4, gl.FLOAT, false, 32); at(5, 4, gl.UNSIGNED_BYTE, true, 48); at(6, 1, gl.FLOAT, false, 52);
        gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, op.end - op.start);
        st.triangles += 2 * (op.end - op.start);
      } else {
        gl.bindBuffer(gl.ARRAY_BUFFER, GL.vbTris);
        const at = (loc, n, type, norm, off) => { gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, n, type, norm, 20, off); gl.vertexAttribDivisor(loc, 0); };
        at(0, 2, gl.FLOAT, false, 0); at(1, 2, gl.FLOAT, false, 8); at(2, 4, gl.UNSIGNED_BYTE, true, 16);
        for (let k = 3; k < 7; k++) gl.disableVertexAttribArray(k);
        gl.drawArrays(gl.TRIANGLES, op.start, op.end - op.start);
        st.triangles += (op.end - op.start) / 3;
      }
      disableAttrs();
      st.draw_calls++;
      return;
    }
    if (op.kind === "sky") {
      gl.useProgram(GL.sky.p);
      gl.disable(gl.DEPTH_TEST); gl.disable(gl.BLEND); gl.depthMask(false); gl.disable(gl.CULL_FACE);
      sceneUniforms(GL.sky, op.cam, op.tsize, lightVP, shadows);
      gl.uniform1f(GL.sky.u.u_flip, -1);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      st.draw_calls++;
      return;
    }
    if (op.kind === "lines") {
      gl.useProgram(GL.line.p);
      gl.enable(gl.DEPTH_TEST); gl.depthFunc(gl.LESS); gl.depthMask(true); gl.disable(gl.BLEND);
      sceneUniforms(GL.line, op.cam, op.tsize, lightVP, shadows);
      gl.bindBuffer(gl.ARRAY_BUFFER, GL.vbLines);
      gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 16, 0);
      gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 4, gl.UNSIGNED_BYTE, true, 16, 12);
      gl.drawArrays(gl.LINES, op.start, op.end - op.start);
      disableAttrs();
      st.draw_calls++;
      return;
    }
    // meshes
    const mi = R.materials[op.mat];
    const skinned = op.kind === "skinned";
    const m = glMesh(op.mesh);
    if (skinned && !m.skin) return;
    const P = skinned ? GL.skin : GL.mesh;
    gl.useProgram(P.p);
    sceneUniforms(P, op.cam, op.tsize, lightVP, shadows);
    materialUniforms(P, op.mat);
    gl.uniform1f(P.u.u_wire, op.kind === "wire" ? 1 : 0);
    if (skinned) { uploadJoints(op.js, op.jn); gl.uniform1i(P.u.u_joints, 2); }
    gl.enable(gl.DEPTH_TEST);
    if (op.kind === "wire") {
      gl.depthFunc(gl.LEQUAL); gl.depthMask(false); setBlend(0); gl.disable(gl.CULL_FACE);
      const e = meshEdges(m);
      bindMeshAttrs(m, op.start, false);
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, e.buf);
      gl.drawElementsInstanced(gl.LINES, e.n, gl.UNSIGNED_INT, 0, op.end - op.start);
      st.draw_calls++;
      return;
    }
    gl.depthFunc(gl.LESS);
    gl.depthMask(!op.transparent && op.blend === 3);
    setBlend(op.blend);
    if (mi.double) gl.disable(gl.CULL_FACE); else { gl.enable(gl.CULL_FACE); gl.cullFace(gl.BACK); gl.frontFace(gl.CW); }
    bindMeshAttrs(m, op.start, skinned);
    gl.drawElementsInstanced(gl.TRIANGLES, m.idx.length, gl.UNSIGNED_INT, 0, op.end - op.start);
    st.triangles += (m.idx.length / 3) * (op.end - op.start);
    st.draw_calls++;
  }

  // ------------------------------------------------------------------ audio (WebAudio)
  const A = { ctx: null, master: null, buses: [], volumes: new Array(8).fill(1), sounds: [null], voices: new Map(), nextVoice: 1 };
  function audioCtx() {
    if (A.ctx || isNode || typeof AudioContext === "undefined") return A.ctx;
    try {
      A.ctx = new AudioContext();
      A.master = A.ctx.createGain();
      A.master.connect(A.ctx.destination);
      for (let i = 0; i < 8; i++) {
        const g = A.ctx.createGain();
        g.connect(i === 0 ? A.ctx.destination : A.master);
        A.buses.push(g);
      }
      A.buses[0] = A.master;
      const resume = () => { if (A.ctx && A.ctx.state !== "running") A.ctx.resume(); };
      for (const ev of ["keydown", "pointerdown", "touchstart"]) addEventListener(ev, resume, { capture: true });
    } catch { A.ctx = null; }
    return A.ctx;
  }
  function wavInfo(b) {
    if (!b || b.length < 44 || String.fromCharCode(...b.subarray(0, 4)) !== "RIFF") return null;
    const dv = new DataView(b.buffer, b.byteOffset, b.byteLength);
    let i = 12, ch = 0, rate = 0, bits = 16;
    while (i + 8 <= b.length) {
      const id = String.fromCharCode(...b.subarray(i, i + 4)), len = dv.getUint32(i + 4, true);
      if (id === "fmt ") { ch = dv.getUint16(i + 10, true); rate = dv.getUint32(i + 12, true); bits = dv.getUint16(i + 22, true); }
      if (id === "data") return { duration: len / (ch * bits / 8) / rate, channels: ch, rate };
      i += 8 + len + (len & 1);
    }
    return null;
  }
  const filesRef = { files: null };
  function fileBytes(path) {
    const f = filesRef.files;
    if (f && path in f) return typeof f[path] === "string" ? new TextEncoder().encode(f[path]) : f[path];
    if (isNode) {
      try { return new Uint8Array(require_fs().readFileSync(path)); } catch { return null; }
    }
    return null;
  }
  let nodeFs = null;
  const require_fs = () => nodeFs;

  // ------------------------------------------------------------------ the frame loop (browser)
  function startLoop(closure) {
    G.loopClosure = closure;
    G.async = true;
    const step = () => {
      if (G.ended) return;
      try {
        X().ff_call_closure0(closure);
        host.flush();
      } catch (e) {
        G.ended = true;
        host.report(e);
        finish();
        return;
      }
      if (!G.ended) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }
  function finish() {
    if (G.loopClosure) { try { X().ff_unpin(G.loopClosure); } catch {} G.loopClosure = 0; }
    if (hasDom) {
      document.body.dataset.gameDone = "1";
      if (typeof window !== "undefined") window.fireflyGameDone = true;
    }
  }

  // ------------------------------------------------------------------ input from the page
  function attachInput() {
    const I = () => G.input;
    const pos = (e) => {
      const r = canvas.getBoundingClientRect();
      return [(e.clientX - r.left) * (G.size[0] / r.width), (e.clientY - r.top) * (G.size[1] / r.height)];
    };
    let last = null;
    canvas.tabIndex = 0;
    canvas.style.outline = "none";
    canvas.addEventListener("pointermove", (e) => {
      if (G.scripted) return;
      const [x, y] = pos(e);
      if (G.cursor === 2 && document.pointerLockElement === canvas) {
        I().delta[0] += e.movementX; I().delta[1] += e.movementY;
      } else if (last) {
        const s = letterbox()[2];
        I().delta[0] += (x - last[0]) / s; I().delta[1] += (y - last[1]) / s;
      }
      last = [x, y];
      setMouseLogical(x, y);
    });
    const btn = (b) => (b === 1 ? 2 : b === 2 ? 1 : b);
    canvas.addEventListener("pointerdown", (e) => {
      if (G.scripted) return;
      canvas.focus();
      const [x, y] = pos(e);
      setMouseLogical(x, y);
      setButton(I(), btn(e.button), true);
      if (G.cursor === 2 && document.pointerLockElement !== canvas && canvas.requestPointerLock) canvas.requestPointerLock();
      try { canvas.setPointerCapture(e.pointerId); } catch {}
      e.preventDefault();
    });
    const up = (e) => { if (!G.scripted) setButton(I(), btn(e.button), false); };
    canvas.addEventListener("pointerup", up);
    canvas.addEventListener("pointercancel", up);
    canvas.addEventListener("contextmenu", (e) => e.preventDefault());
    canvas.addEventListener("wheel", (e) => {
      if (G.scripted) return;
      const k = e.deltaMode === 0 ? 1 / 100 : e.deltaMode === 1 ? 1 / 3 : 1;
      I().wheel[0] += -e.deltaX * k; I().wheel[1] += -e.deltaY * k;
      e.preventDefault();
    }, { passive: false });
    canvas.style.touchAction = "none";
    addEventListener("keydown", (e) => {
      if (G.scripted || G.ended) return;
      const k = codeIndex.get(e.code);
      if (k !== undefined) setKey(I(), k, true);
      if (e.key && e.key.length === 1 && !e.ctrlKey && !e.metaKey) I().text += e.key;
      if (document.activeElement === canvas || document.activeElement === document.body) {
        if (k !== undefined && (k >= 36 && k <= 50 || k === 39)) e.preventDefault();
      }
    });
    addEventListener("keyup", (e) => {
      if (G.scripted) return;
      const k = codeIndex.get(e.code);
      if (k !== undefined) setKey(I(), k, false);
    });
    addEventListener("blur", () => {
      for (let k = 0; k < 128; k++) setKey(I(), k, false);
      for (let b = 0; b < 5; b++) setButton(I(), b, false);
    });
  }
  function pollPads() {
    if (G.scripted || typeof navigator === "undefined" || !navigator.getGamepads) return;
    const list = Array.from(navigator.getGamepads() || []).filter(Boolean);
    const I = G.input;
    while (I.pads.length < list.length) I.pads.push(newPad(""));
    I.pads.length = list.length;
    list.forEach((gp, i) => {
      const p = I.pads[i];
      p.name = gp.id; p.connected = gp.connected;
      gp.buttons.forEach((b, j) => { if (j < STD_TO_PAD.length) setPad(p, STD_TO_PAD[j], b.pressed); });
      const dz = (v) => (Math.abs(v) < 0.15 ? 0 : v);
      for (let a = 0; a < 4; a++) p.axes[a] = dz(gp.axes[a] || 0);
      p.axes[4] = gp.buttons[6] ? gp.buttons[6].value : 0;
      p.axes[5] = gp.buttons[7] ? gp.buttons[7].value : 0;
    });
  }

  function pollScript() {
    const I = G.input;
    for (;;) {
      if (G.wait > 0) { G.wait--; break; }
      const s = G.script.shift();
      if (!s) {
        if (G.extra > 0) { G.extra--; break; }
        return false;
      }
      switch (s[0]) {
        case "wait": G.wait = s[1]; break;
        case "kd": setKey(I, s[1], true); break;
        case "ku": setKey(I, s[1], false); break;
        case "mm": {
          const [ox, oy] = I.mouse;
          setMouseLogical(s[1], s[2]);
          if (ox >= 0) { I.delta[0] += I.mouse[0] - ox; I.delta[1] += I.mouse[1] - oy; }
          break;
        }
        case "md": setButton(I, s[1], true); break;
        case "mu": setButton(I, s[1], false); break;
        case "wheel": I.wheel[1] += s[1]; break;
        case "text": I.text += s[1]; break;
        case "pd": setPad(I.pads[0], s[1], true); break;
        case "pu": setPad(I.pads[0], s[1], false); break;
        case "pa": I.pads[0].axes[s[1]] = Math.max(-1, Math.min(1, s[2])); break;
        case "resize": G.size = [Math.max(1, s[1]), Math.max(1, s[2])]; resizeCanvas(); break;
        case "quit": G.script = []; G.extra = 0; return false;
      }
    }
    return true;
  }

  function resizeCanvas() {
    if (!canvas) return;
    canvas.width = Math.max(1, Math.round(G.size[0] * G.scale));
    canvas.height = Math.max(1, Math.round(G.size[1] * G.scale));
    canvas.style.width = G.size[0] + "px";
    canvas.style.height = G.size[1] + "px";
  }

  function makeCanvas(title) {
    if (!hasDom) return null;
    let c = opts.canvas || document.getElementById("firefly-game");
    if (!c) {
      c = document.createElement("canvas");
      c.id = "firefly-game";
      const root = opts.root || document.getElementById("game-root") || document.getElementById("ui-root") || document.body;
      root.appendChild(c);
    }
    c.style.display = "block";
    c.setAttribute("aria-label", title);
    if (typeof document !== "undefined" && title) document.title = title;
    return c;
  }

  const B = (v) => (v ? 1 : 0);
  // ------------------------------------------------------------------ the imports
  const imports = {
    gfx_image_diff: () => 1.0,
    gfx_open(title, w, h, flags, msaa) {
      if (G.open) fail("run_game() cannot be called while another game is running");
      G.open = true; G.quit = false; G.ended = false;
      G.size = [Math.min(16384, Math.max(1, w)), Math.min(16384, Math.max(1, h))];
      G.vsync = !!(flags & 1); G.pixelArt = !!(flags & 8); G.msaa = msaa >= 4 ? 4 : 1;
      G.frameNo = 0; G.time = 0; G.last = 0; G.start = 0;
      G.input = newInput();
      if (G.pixelArt) for (const t of R.textures.slice(3)) if (t && !t.nearest) { t.nearest = true; t.glFilter = null; }
      const src = G.pendingScript ?? (params.get("script") || env.FIREFLY_GFX_SCRIPT || null);
      G.pendingScript = null;
      G.scripted = src !== null && src !== "";
      const headlessEnv = env.FIREFLY_GFX_HEADLESS && env.FIREFLY_GFX_HEADLESS !== "0";
      G.script = null;
      if (G.scripted || !hasDom || headlessEnv) {
        try { G.script = parseScript(src || ""); } catch (e) { fail(e.message); }
        const extra = Number(params.get("frames") || env.FIREFLY_GFX_FRAMES || (G.scripted ? 1 : hasDom ? 3 : 60));
        G.extra = extra; G.wait = 0;
        G.scripted = true;
        if (G.script.some((s) => s[0] === "pd" || s[0] === "pu" || s[0] === "pa")) G.input.pads.push(newPad("Scripted gamepad"));
        G.input.mouse = [-1, -1];
      }
      title = str(title);
      canvas = makeCanvas(title);
      if (canvas && !gl) {
        G.scale = opts.scale || (typeof devicePixelRatio !== "undefined" ? devicePixelRatio : 1);
        if (params.get("scale")) G.scale = Number(params.get("scale"));
        resizeCanvas();
        if (!initGL()) { canvas = null; console.warn("firefly: WebGL2 is not available; running without drawing"); }
        else attachInput();
      } else if (canvas) resizeCanvas();
      audioCtx();
    },
    gfx_virtual(w, h) { G.virt = w > 0 && h > 0 ? [Math.min(16384, w), Math.min(16384, h)] : null; },
    gfx_script(s) {
      const src = str(s);
      try { parseScript(src); } catch (e) { fail(e.message); }
      G.pendingScript = src;
    },
    gfx_run_async(closure) {
      // a page: frames run from requestAnimationFrame; Node / no page: run_game loops in place
      if (!hasDom || typeof requestAnimationFrame === "undefined" || opts.sync) return 0;
      startLoop(closure);
      return 1;
    },
    gfx_poll() {
      if (!G.open) fail("__gfx_poll outside run_game()");
      if (G.quit) return 0;
      frameReset();
      if (G.scripted) {
        if (!pollScript()) return 0;
        G.dt = 1 / 60; G.time = G.frameNo / 60; G.fps = 60;
      } else {
        pollPads();
        const now = performance.now();
        if (!G.start) G.start = now;
        G.dt = G.last ? Math.min((now - G.last) / 1000, 0.25) : 1 / 60;
        G.last = now;
        G.time = (now - G.start) / 1000;
        G.fpsFrames++;
        if (!G.fpsSince) G.fpsSince = now;
        if (now - G.fpsSince >= 500) { G.fps = G.fpsFrames / ((now - G.fpsSince) / 1000); G.fpsFrames = 0; G.fpsSince = now; }
      }
      G.frameNo++;
      return 1;
    },
    gfx_dt: () => G.dt,
    gfx_end_update() {
      const I = G.input;
      I.pressed.fill(0); I.released.fill(0); I.bpressed.fill(0); I.breleased.fill(0);
      I.text = ""; I.delta = [0, 0]; I.wheel = [0, 0];
      for (const p of I.pads) { p.pressed.fill(0); p.released.fill(0); }
    },
    gfx_present() {
      if (gl && canvas) {
        try { G.stats = render(); } catch (e) { fail("WebGL: " + (e && e.message || e)); }
      } else {
        G.stats = { draw_calls: F.cmds.length, quads: F.quads.n, triangles: 0, meshes: F.models.length + F.skinned.length, commands: F.cmds.length, passes: 0 };
      }
    },
    gfx_shutdown() {
      G.open = false;
      G.ended = true;
      if (G.async) finish();
    },
    gfx_quit() { G.quit = true; },
    gfx_time: () => G.time,
    gfx_fps: () => G.fps,
    gfx_frame: () => G.frameNo,
    gfx_size(which) {
      const [w, h] = gameSize();
      return [w, h, G.scale, G.size[0], G.size[1]][Math.min(4, Math.max(0, which))];
    },
    gfx_set_title(t) { if (hasDom) document.title = str(t); },
    gfx_set_fullscreen(on) {
      if (!canvas) return;
      if (on && canvas.requestFullscreen) canvas.requestFullscreen().catch(() => {});
      else if (!on && document.fullscreenElement) document.exitFullscreen().catch(() => {});
    },
    gfx_set_vsync(on) { G.vsync = !!on; },
    gfx_stat(name) {
      const n = str(name);
      const s = G.stats;
      const v = { draw_calls: s.draw_calls, quads: s.quads, sprites: s.quads, triangles: s.triangles, meshes: s.meshes, commands: s.commands, passes: s.passes, gpu: gl ? 1 : 0, textures: R.textures.length - 1 }[n];
      if (v === undefined) fail(`unknown statistic '${n}' (draw_calls, sprites, triangles, meshes, commands, passes, gpu, textures)`);
      return v;
    },
    gfx_gpu_name() {
      let n = "none";
      if (gl) {
        const dbg = gl.getExtension("WEBGL_debug_renderer_info");
        n = "WebGL2 " + (dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER));
      }
      return host.newString(n);
    },
    // ---- input
    gfx_key(name, mode) {
      const n = str(name);
      const k = keySel(n);
      if (!k) fail(`unknown key '${n}'`);
      const arr = mode === 0 ? G.input.down : mode === 1 ? G.input.pressed : G.input.released;
      return B(k.some((i) => arr[i]));
    },
    gfx_text: () => host.newString(G.input.text),
    gfx_mouse(which) {
      const I = G.input;
      return [I.mouse[0], I.mouse[1], I.delta[0], I.delta[1], I.wheel[1], I.wheel[0]][Math.min(5, Math.max(0, which))];
    },
    gfx_button(b, mode) {
      const k = Math.min(4, Math.max(0, b));
      const I = G.input;
      return B((mode === 0 ? I.buttons : mode === 1 ? I.bpressed : I.breleased)[k]);
    },
    gfx_cursor(mode) {
      G.cursor = mode;
      if (!canvas) return;
      canvas.style.cursor = mode === 0 ? "" : "none";
      if (mode !== 2 && document.pointerLockElement === canvas) document.exitPointerLock();
    },
    gfx_pad_count: () => G.input.pads.length,
    gfx_pad_button(pad, name, mode) {
      const n = str(name);
      const b = padButton(n);
      if (b < 0) fail(`unknown gamepad button '${n}' (A, B, X, Y, LB, RB, LT, RT, Back, Start, Guide, LStick, RStick, DPadUp, DPadDown, DPadLeft, DPadRight)`);
      const p = G.input.pads[Math.max(0, pad)];
      if (!p) return 0;
      return B((mode === 0 ? p.down : mode === 1 ? p.pressed : p.released)[b]);
    },
    gfx_pad_axis(pad, name) {
      const n = str(name);
      const a = padAxis(n);
      if (a < 0) fail(`unknown gamepad axis '${n}' (LeftX, LeftY, RightX, RightY, LT, RT)`);
      const p = G.input.pads[Math.max(0, pad)];
      return p ? p.axes[a] : 0;
    },
    gfx_pad_name(pad) {
      const p = G.input.pads[Math.max(0, pad)];
      return host.newString(p && p.connected ? p.name : "");
    },
    // ---- resources
    gfx_texture_load(path) {
      const p = str(path);
      const img = images.get(normPath(p));
      if (img) {
        R.textures.push({ w: img.w, h: img.h, nearest: G.pixelArt, bmp: img.bmp, version: 1 });
        return R.textures.length - 1;
      }
      const bytes = fileBytes(p);
      const dims = bytes && imageDims(bytes);
      if (dims && !hasDom) {
        R.textures.push({ w: dims[0], h: dims[1], nearest: G.pixelArt, pixels: null, version: 1 });
        return R.textures.length - 1;
      }
      fail(`cannot load texture '${p}': not preloaded (in the browser, assets must be in the program's assets/ folder or named by a string literal in the program, so the build can include them)`);
    },
    gfx_texture_bytes(data, key) {
      const k = str(key);
      const img = images.get(normPath(k)) || images.get(k);
      if (img) { R.textures.push({ w: img.w, h: img.h, nearest: G.pixelArt, bmp: img.bmp, version: 1 }); return R.textures.length - 1; }
      // not decoded ahead (Node): sizes from the header
      const p = Number(data) >>> 0;
      if (p) {
        const n = Number(new DataView(u8().buffer).getBigInt64(p, true));
        const dims = imageDims(u8().slice(p + 8, p + 8 + n));
        if (dims) { R.textures.push({ w: dims[0], h: dims[1], nearest: G.pixelArt, pixels: null, version: 1 }); return R.textures.length - 1; }
      }
      return 0;
    },
    gfx_texture_reload: () => 0,
    gfx_texture_pixels(w, h, px) {
      if (w <= 0 || h <= 0 || w > 16384 || h > 16384) fail(`bad texture size ${w}x${h}`);
      const src = iarr(px);
      const n = w * h;
      if (src.length < n) fail(`Texture.from_pixels: ${w}x${h} needs ${n} colours, got ${src.length}`);
      const out = new Uint8Array(n * 4);
      for (let i = 0; i < n; i++) {
        const c = Number(BigInt.asUintN(32, src[i]));
        out[i * 4] = (c >>> 16) & 255; out[i * 4 + 1] = (c >>> 8) & 255; out[i * 4 + 2] = c & 255; out[i * 4 + 3] = 255 - ((c >>> 24) & 255);
      }
      R.textures.push({ w, h, nearest: G.pixelArt, pixels: out, version: 1 });
      return R.textures.length - 1;
    },
    gfx_texture_size(t, which) { t = texCheck(t); return which === 0 ? R.textures[t].w : R.textures[t].h; },
    gfx_texture_filter(t, smooth) { t = texCheck(t); R.textures[t].nearest = !smooth; R.textures[t].glFilter = null; },
    gfx_target_create(w, h) {
      if (w <= 0 || h <= 0 || w > 8192 || h > 8192) fail(`bad render target size ${w}x${h}`);
      R.textures.push({ w, h, nearest: G.pixelArt, isTarget: true, version: 1 });
      return R.textures.length - 1;
    },
    gfx_font_load(path) {
      const p = str(path);
      const fam = fontFaces.get(normPath(p));
      if (!fam && hasDom) fail(`cannot load font '${p}': not preloaded`);
      R.fonts.push({ family: fam ? `"${fam}"` : R.fonts[0].family });
      return R.fonts.length - 1;
    },
    gfx_text_size(font, s, size, which) { return measureText(font, str(s), size)[which === 0 ? 0 : 1]; },
    gfx_mesh_primitive(kind, detail) {
      const k = str(kind);
      const d = primitive(k, detail);
      if (!d) fail(`unknown mesh primitive '${k}' (cube, sphere, plane, cylinder)`);
      R.meshes.push({ verts: d.verts, idx: d.idx, skin: null, version: 1 });
      return R.meshes.length - 1;
    },
    gfx_mesh_create(verts, idx, normals) {
      const v = farr(verts), ix = iarr(idx);
      if (v.length % 8 !== 0) fail("Mesh: the vertex array needs 8 floats per vertex (x, y, z, nx, ny, nz, u, v)");
      const nv = v.length / 8;
      const vf = new Float32Array(v);
      const ii = new Uint32Array(ix.length);
      for (let i = 0; i < ix.length; i++) {
        const k = Number(ix[i]);
        if (k < 0 || k >= nv) fail(`Mesh: index ${k} out of range (mesh has ${nv} vertices)`);
        ii[i] = k;
      }
      if (ii.length % 3 !== 0) fail("Mesh: the index count must be a multiple of 3 (triangles)");
      if (normals) computeNormals(vf, ii);
      R.meshes.push({ verts: vf, idx: ii, skin: null, version: 1 });
      return R.meshes.length - 1;
    },
    gfx_mesh_info(m, which) { m = meshCheck(m); return which === 0 ? R.meshes[m].verts.length / 8 : R.meshes[m].idx.length / 3; },
    gfx_mesh_skin(m, arr) {
      m = meshCheck(m);
      const a = farr(arr), mi = R.meshes[m];
      if (a.length !== (mi.verts.length / 8) * 8) fail(`mesh skin data needs 8 floats per vertex (${mi.verts.length / 8} vertices, got ${a.length} floats)`);
      mi.skin = new Float32Array(a);
      mi.version++;
    },
    gfx_material_create() {
      R.materials.push({ color: [1, 1, 1, 1], emissive: [0, 0, 0], metallic: 0, roughness: 0.6, unlit: false, double: false, shadows: true, wire: false, tex: 0, shader: 0, uv: [1, 1, 0, 0] });
      return R.materials.length - 1;
    },
    gfx_material_set(m, prop, v) {
      m = matCheck(m);
      const p = str(prop), x = R.materials[m];
      switch (p) {
        case "metallic": x.metallic = Math.min(1, Math.max(0, v)); break;
        case "roughness": x.roughness = Math.min(1, Math.max(0.03, v)); break;
        case "alpha": x.color[3] = Math.min(1, Math.max(0, v)); break;
        case "unlit": x.unlit = v !== 0; break;
        case "double_sided": x.double = v !== 0; break;
        case "cast_shadows": x.shadows = v !== 0; break;
        case "wireframe": x.wire = v !== 0; break;
        case "uv_scale_x": x.uv[0] = v; break;
        case "uv_scale_y": x.uv[1] = v; break;
        case "uv_offset_x": x.uv[2] = v; break;
        case "uv_offset_y": x.uv[3] = v; break;
        default: fail(`unknown material property '${p}'`);
      }
    },
    gfx_material_color(m, prop, c) {
      m = matCheck(m);
      const p = str(prop), x = R.materials[m], l = colorLinear(c);
      if (p === "color") x.color = l;
      else if (p === "emissive") x.emissive = [l[0], l[1], l[2]];
      else fail(`unknown material colour '${p}'`);
    },
    gfx_material_texture(m, t) { m = matCheck(m); R.materials[m].tex = t === 0 ? 0 : texCheck(t); },
    gfx_material_shader(m, s) { m = matCheck(m); R.materials[m].shader = s; },
    gfx_shader_create(src) {
      if (!G.warnedShader) { console.warn("firefly: custom WGSL shaders are not available in the browser yet; the built-in lighting is used"); G.warnedShader = true; }
      R.shaders.push(str(src));
      return R.shaders.length - 1;
    },
    // ---- 2D state
    gfx_clear(c) {
      const t = F.target;
      F.clears = F.clears.filter((x) => x[0] !== t);
      F.clears.push([t, colorLinear(c)]);
      if (!F.targets.includes(t)) F.targets.push(t);
    },
    gfx_layer(z) { F.layer = z; },
    gfx_blend(mode) { F.blend = Math.min(3, Math.max(0, mode)); },
    gfx_camera2d(x, y, zoom, rot) { F.cams2.push({ x, y, zoom: Math.max(1e-6, zoom), rot, screen: false }); F.cam2 = F.cams2.length - 1; },
    gfx_camera_reset() { F.cam2 = 0; },
    gfx_begin_target(t) {
      t = texCheck(t);
      if (!R.textures[t].isTarget) fail("begin_target() needs a RenderTarget");
      if (F.target === t || F.targetStack.some((x) => x[0] === t)) fail("a render target cannot be drawn into while it is already being drawn into");
      F.targetStack.push([F.target, F.cam2]);
      F.target = t; F.cam2 = 0;
      if (!F.targets.includes(t)) {
        const pos = F.targets.indexOf(0);
        F.targets.splice(pos < 0 ? F.targets.length : pos, 0, t);
      }
    },
    gfx_end_target() {
      const s = F.targetStack.pop();
      if (!s) fail("end_target() without begin_target()");
      F.target = s[0]; F.cam2 = s[1];
    },
    // ---- 2D drawing
    gfx_sprite(t, sx, sy, sw, sh, x, y, w, h, rot, ox, oy, color, flags) {
      t = texCheck(t);
      const ti = R.textures[t];
      const tw = ti.w, th = ti.h;
      if (sw <= 0) sw = tw;
      if (sh <= 0) sh = th;
      let u0 = sx / tw, v0 = sy / th, u1 = (sx + sw) / tw, v1 = (sy + sh) / th;
      if (flags & 1) [u0, u1] = [u1, u0];
      if (flags & 2) [v0, v1] = [v1, v0];
      quad(t, x, y, w < 0 ? sw : w, h < 0 ? sh : h, ox, oy, rot, 0, u0, v0, u1, v1, color, 0);
    },
    gfx_rect(x, y, w, h, rot, ox, oy, color) { quad(TEX_WHITE, x, y, w, h, ox, oy, rot, 0, 0, 0, 1, 1, color, 0); },
    gfx_circle(x, y, r, color, thickness) {
      r = Math.max(0, r);
      let kind = 1, param = 0;
      if (thickness > 0 && thickness < r) { kind = 2; param = Math.max(0, (r - thickness) / r); }
      quad(TEX_WHITE, x, y, 2 * r, 2 * r, 0.5, 0.5, 0, kind, 0, 0, 1, 1, color, param);
    },
    gfx_line(x1, y1, x2, y2, width, color) {
      const dx = x2 - x1, dy = y2 - y1;
      quad(TEX_WHITE, x1, y1, Math.hypot(dx, dy), Math.max(0, width), 0, 0.5, Math.atan2(dy, dx), 0, 0, 0, 1, 1, color, 0);
    },
    gfx_poly(xs, ys, color) {
      const X_ = farr(xs), Y_ = farr(ys);
      const pts = [];
      for (let i = 0; i < Math.min(X_.length, Y_.length); i++) pts.push([X_[i], Y_[i]]);
      const tri = triangulate(pts);
      const c = colorBytes(color);
      const s0 = F.tris.n;
      for (const i of tri) {
        const k = F.tris.add(), o = k * 5;
        F.tris.f[o] = pts[i][0]; F.tris.f[o + 1] = pts[i][1]; F.tris.f[o + 2] = 0.5; F.tris.f[o + 3] = 0.5;
        F.tris.b.set(c, k * 20 + 16);
      }
      if (F.tris.n > s0) push("tris", TEX_WHITE, 0, s0, F.tris.n, F.cam2);
    },
    gfx_text_draw(font, s, x, y, size, color) {
      const txt = str(s);
      if (!textCtx()) { // no canvas (Node): count glyph quads only
        for (const ch of txt) if (ch !== "\n" && ch !== " ") quad(TEX_FONT, x, y, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, color, 0);
        return;
      }
      const scale = G.virt || F.target !== 0 ? 1 : G.scale;
      const rpx = Math.min(512, Math.max(1, Math.round(size * scale)));
      const k = size / rpx;
      const [asc, line] = lineMetrics(font, rpx);
      let pen = 0, base = asc;
      for (const ch of txt) {
        if (ch === "\n") { pen = 0; base += line; continue; }
        const g = glyph(font, ch, rpx);
        if (!g.empty) {
          const gx = Math.round(pen + g.ox), gy = Math.round(base + g.oy);
          quad(TEX_FONT, x + gx * k, y + gy * k, g.w * k, g.h * k, 0, 0, 0, 0, g.x / ATLAS, g.y / ATLAS, (g.x + g.w) / ATLAS, (g.y + g.h) / ATLAS, color, 0);
        }
        pen += g.adv;
      }
    },
    // ---- 3D
    gfx_camera3d(px, py, pz, tx, ty, tz, ux, uy, uz, fov, near, far, ortho) {
      const sky = F.cam3 >= 0 ? F.cams3[F.cam3].sky : [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]];
      near = Math.max(1e-4, near);
      F.cams3.push({ eye: [px, py, pz], target: [tx, ty, tz], up: [ux, uy, uz], fov: Math.min(179, Math.max(1, fov)) * Math.PI / 180, near, far: Math.max(far, near + 1e-3), ortho: Math.max(0, ortho), sky });
      F.cam3 = F.cams3.length - 1;
    },
    gfx_sky(top, horizon, bottom) {
      const cam = needCam3();
      F.cams3[cam].sky = [colorLinear(top), colorLinear(horizon), colorLinear(bottom)];
      push("sky", 0, 0, 0, 0, cam);
    },
    gfx_ambient(c, k) { const l = colorLinear(c); F.ambient = [l[0] * k, l[1] * k, l[2] * k]; },
    gfx_dir_light(dx, dy, dz, c, k, shadows) {
      if (F.dirs.length >= 4) fail("at most 4 directional lights per frame");
      const l = colorLinear(c);
      F.dirs.push({ dir: M.norm([dx, dy, dz]), color: [l[0] * k, l[1] * k, l[2] * k], shadows: !!shadows && !F.dirs.some((d) => d.shadows) });
    },
    gfx_point_light(x, y, z, c, k, range) {
      if (F.points.length >= 16) fail("at most 16 point lights per frame");
      const l = colorLinear(c);
      F.points.push({ pos: [x, y, z], color: [l[0] * k, l[1] * k, l[2] * k], range: Math.max(1e-3, range) });
    },
    gfx_shadow_area(e) { F.shadowExtent = Math.max(0, e); },
    gfx_draw_trs(m, mat, px, py, pz, qx, qy, qz, qw, sx, sy, sz, tint) {
      m = meshCheck(m); mat = matCheck(mat);
      pushMesh(m, mat, [M.trs([px, py, pz], [qx, qy, qz, qw], [sx, sy, sz])], colorLinear(tint));
    },
    gfx_draw_matrix(m, mat, arr, tint) {
      const a = farr(arr);
      if (a.length < 16) fail("draw_matrix: the matrix needs 16 floats (column-major)");
      pushMesh(meshCheck(m), matCheck(mat), [Array.from(a.subarray(0, 16))], colorLinear(tint));
    },
    gfx_draw_instances(m, mat, arr, tint) {
      const a = farr(arr);
      if (a.length % 16 !== 0) fail("draw_instances: the array needs 16 floats (a column-major matrix) per instance");
      const ms = [];
      for (let i = 0; i < a.length; i += 16) ms.push(Array.from(a.subarray(i, i + 16)));
      pushMesh(meshCheck(m), matCheck(mat), ms, colorLinear(tint));
    },
    gfx_draw_skinned(m, mat, marr, jarr, tint) {
      const a = farr(marr), j = farr(jarr);
      if (a.length < 16 || j.length % 16 !== 0) fail("draw_skinned: needs a 16-float matrix and 16 floats per joint");
      m = meshCheck(m); mat = matCheck(mat);
      const cam = needCam3();
      const n = Math.min(64, j.length / 16);
      const js = F.joints.length;
      for (let i = 0; i < n; i++) F.joints.push(new Float32Array(j.subarray(i * 16, i * 16 + 16)));
      const s = F.skinned.length;
      F.skinned.push({ m: Array.from(a.subarray(0, 16)), tint: colorLinear(tint), js, jn: n });
      push("skinned", m, mat, s, s + 1, cam);
    },
    gfx_line3d(x1, y1, z1, x2, y2, z2, color) {
      const cam = needCam3();
      const c = colorBytes(color);
      const s = F.lines.n;
      for (const p of [[x1, y1, z1], [x2, y2, z2]]) {
        const k = F.lines.add();
        F.lines.f[k * 4] = p[0]; F.lines.f[k * 4 + 1] = p[1]; F.lines.f[k * 4 + 2] = p[2];
        F.lines.b.set(c, k * 16 + 12);
      }
      push("lines", 0, 0, s, s + 2, cam);
    },
    gfx_trs_matrix(out, parent, px, py, pz, qx, qy, qz, qw, sx, sy, sz) {
      const p = farr(parent);
      const local = M.trs([px, py, pz], [qx, qy, qz, qw], [sx, sy, sz]);
      const m = p.length >= 16 ? M.mul(Array.from(p.subarray(0, 16)), local) : local;
      if (!out) return;
      const o = farr(out);
      if (o.length < 16) fail("matrix output array needs 16 floats");
      for (let i = 0; i < 16; i++) o[i] = Math.fround(m[i]);
    },
    gfx_project(x, y, z, which) {
      const cam = needCam3();
      const [w, h] = gameSize();
      const c = M.tp(cam3ViewProj(F.cams3[cam], w / h), [x, y, z]);
      const iw = Math.abs(c[3]) < 1e-9 ? 0 : 1 / c[3];
      return which === 0 ? (c[0] * iw * 0.5 + 0.5) * w : which === 1 ? (0.5 - c[1] * iw * 0.5) * h : c[3];
    },
    // ---- audio
    audio_load(path, stream) {
      const p = str(path);
      const n = normPath(p);
      const d = audioData.get(n);
      if (d) { A.sounds.push(d); return A.sounds.length - 1; }
      const bytes = fileBytes(p);
      if (bytes) {
        const info = wavInfo(bytes) || { duration: 0, channels: 2, rate: 44100 };
        A.sounds.push({ buffer: null, ...info });
        return A.sounds.length - 1;
      }
      host.setError && host.setError(`cannot find '${p}'`);
      return 0;
    },
    audio_samples(arr, channels, rate) {
      const a = farr(arr);
      const ch = Math.min(2, Math.max(1, channels)), frames = Math.floor(a.length / ch);
      const ctx = audioCtx();
      let buffer = null;
      if (ctx && frames > 0) {
        buffer = ctx.createBuffer(ch, frames, Math.min(384000, Math.max(3000, rate)));
        for (let c = 0; c < ch; c++) {
          const d = buffer.getChannelData(c);
          for (let i = 0; i < frames; i++) d[i] = a[i * ch + c];
        }
      }
      A.sounds.push({ buffer, duration: frames / Math.max(1, rate), channels: ch, rate });
      return A.sounds.length - 1;
    },
    audio_play(snd, bus, vol, pitch, pan, looping) {
      const s = A.sounds[snd];
      if (!s) return 0;
      const id = A.nextVoice++;
      const v = { id, s, bus: Math.min(7, Math.max(0, bus)), vol: Math.max(0, vol), pitch: Math.max(0.01, pitch), pan, looping: !!looping, state: 1, offset: 0, started: 0, src: null, gain: null, panner: null };
      A.voices.set(id, v);
      const ctx = audioCtx();
      if (!ctx || !s.buffer) {
        // no audio output: the voice still ends after its duration (in game time)
        v.endsAt = looping ? Infinity : G.time + s.duration / v.pitch;
        return id;
      }
      v.gain = ctx.createGain();
      v.gain.gain.value = v.vol;
      v.panner = ctx.createStereoPanner ? ctx.createStereoPanner() : null;
      if (v.panner) { v.panner.pan.value = pan; v.gain.connect(v.panner); v.panner.connect(A.buses[v.bus]); }
      else v.gain.connect(A.buses[v.bus]);
      startVoice(v, 0);
      return id;
    },
    audio_voice(id, prop, val) {
      const v = A.voices.get(id);
      if (!v) return;
      switch (prop) {
        case 0: v.vol = Math.max(0, val); if (v.gain) v.gain.gain.setTargetAtTime(v.vol, A.ctx.currentTime, 0.005); break;
        case 1: v.pitch = Math.max(0.01, val); if (v.src) v.src.playbackRate.value = v.pitch; break;
        case 2: v.pan = Math.min(1, Math.max(-1, val)); if (v.panner) v.panner.pan.setTargetAtTime(v.pan, A.ctx.currentTime, 0.005); break;
        case 3:
          if (val && v.state === 1) {
            if (v.src) { v.offset = voiceOffset(v); v.src.onended = null; v.src.stop(); v.src = null; }
            v.state = 2;
          } else if (!val && v.state === 2) {
            v.state = 1;
            if (v.gain) startVoice(v, v.offset);
          }
          break;
        case 4: v.state = 0; if (v.src) { v.src.onended = null; try { v.src.stop(); } catch {} } A.voices.delete(id); break;
        case 5: v.looping = val !== 0; if (v.src) v.src.loop = v.looping; break;
      }
    },
    audio_voice_state(id) {
      const v = A.voices.get(id);
      if (!v) return 0;
      if (v.endsAt !== undefined && G.time >= v.endsAt && v.state === 1) { A.voices.delete(id); return 0; }
      return v.state;
    },
    audio_bus(bus, val) {
      if (bus < 0 || bus >= 8) return;
      A.volumes[bus] = Math.max(0, val);
      if (A.buses[bus]) A.buses[bus].gain.value = A.volumes[bus];
    },
    audio_info(snd, which) {
      if (snd === 0) return which === 8 ? A.voices.size : 0;
      const s = A.sounds[snd];
      if (!s) return 0;
      return which === 0 ? s.duration : which === 1 ? s.channels : which === 2 ? s.rate : 0;
    },
    audio_advance() {},
  };
  function voiceOffset(v) {
    const t = (A.ctx.currentTime - v.started) * v.pitch + v.startOffset;
    const d = v.s.buffer.duration;
    return v.looping ? t % d : Math.min(t, d);
  }
  function startVoice(v, offset) {
    const src = A.ctx.createBufferSource();
    src.buffer = v.s.buffer;
    src.loop = v.looping;
    src.playbackRate.value = v.pitch;
    src.connect(v.gain);
    src.onended = () => { if (v.src === src) { v.state = 0; A.voices.delete(v.id); } };
    v.started = A.ctx.currentTime;
    v.startOffset = offset;
    src.start(0, offset);
    v.src = src;
  }
  function pushMesh(mesh, mat, models, tint) {
    const cam = needCam3();
    const s = F.models.length;
    for (const m of models) F.models.push({ m, tint });
    push("mesh", mesh, mat, s, s + models.length, cam);
  }
  function triangulate(pts) {
    const n = pts.length;
    if (n < 3) return [];
    let area = 0;
    for (let i = 0; i < n; i++) { const a = pts[i], b = pts[(i + 1) % n]; area += a[0] * b[1] - b[0] * a[1]; }
    const idx = [...Array(n).keys()];
    if (area < 0) idx.reverse();
    const out = [];
    const cross = (a, b, c) => (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    const inside = (p, a, b, c) => cross(a, b, p) >= 0 && cross(b, c, p) >= 0 && cross(c, a, p) >= 0;
    let guard = 0;
    while (idx.length > 3 && guard++ < 10000) {
      let found = false;
      for (let i = 0; i < idx.length; i++) {
        const ia = idx[(i + idx.length - 1) % idx.length], ib = idx[i], ic = idx[(i + 1) % idx.length];
        const a = pts[ia], b = pts[ib], c = pts[ic];
        if (cross(a, b, c) <= 0) continue;
        let ok = true;
        for (const j of idx) if (j !== ia && j !== ib && j !== ic && inside(pts[j], a, b, c)) { ok = false; break; }
        if (!ok) continue;
        out.push(ia, ib, ic);
        idx.splice(i, 1);
        found = true;
        break;
      }
      if (!found) break;
    }
    if (idx.length === 3) out.push(idx[0], idx[1], idx[2]);
    return out;
  }
  function computeNormals(v, idx) {
    const n = v.length / 8;
    for (let i = 0; i < n; i++) { v[i * 8 + 3] = 0; v[i * 8 + 4] = 0; v[i * 8 + 5] = 0; }
    for (let t = 0; t + 2 < idx.length; t += 3) {
      const a = idx[t], b = idx[t + 1], c = idx[t + 2];
      const p = (i) => [v[i * 8], v[i * 8 + 1], v[i * 8 + 2]];
      const nn = M.cross(M.sub(p(b), p(a)), M.sub(p(c), p(a)));
      for (const i of [a, b, c]) { v[i * 8 + 3] += nn[0]; v[i * 8 + 4] += nn[1]; v[i * 8 + 5] += nn[2]; }
    }
    for (let i = 0; i < n; i++) {
      const q = M.norm([v[i * 8 + 3], v[i * 8 + 4], v[i * 8 + 5]]);
      v[i * 8 + 3] = q[0]; v[i * 8 + 4] = q[1]; v[i * 8 + 5] = q[2];
    }
  }
  // the built-in primitives (rt/src/gfx/mesh.rs)
  function primitive(kind, detail) {
    const V = [], I = [];
    const vert = (p, n, uv) => V.push(p[0], p[1], p[2], n[0], n[1], n[2], uv[0], uv[1]);
    if (kind === "cube") {
      const faces = [[[0, 0, 1], [1, 0, 0], [0, 1, 0]], [[0, 0, -1], [-1, 0, 0], [0, 1, 0]], [[1, 0, 0], [0, 0, -1], [0, 1, 0]], [[-1, 0, 0], [0, 0, 1], [0, 1, 0]], [[0, 1, 0], [1, 0, 0], [0, 0, -1]], [[0, -1, 0], [1, 0, 0], [0, 0, 1]]];
      for (const [n, u, w] of faces) {
        const b = V.length / 8;
        for (const [su, sv] of [[-1, -1], [1, -1], [1, 1], [-1, 1]]) {
          vert([n[0] * 0.5 + u[0] * su * 0.5 + w[0] * sv * 0.5, n[1] * 0.5 + u[1] * su * 0.5 + w[1] * sv * 0.5, n[2] * 0.5 + u[2] * su * 0.5 + w[2] * sv * 0.5], n, [(su + 1) / 2, 1 - (sv + 1) / 2]);
        }
        I.push(b, b + 1, b + 2, b, b + 2, b + 3);
      }
    } else if (kind === "sphere") {
      const seg = detail > 0 ? Math.max(3, detail) : 32, rings = Math.max(2, Math.floor(seg / 2));
      for (let r = 0; r <= rings; r++) {
        const phi = Math.PI * r / rings;
        for (let s = 0; s <= seg; s++) {
          const th = 2 * Math.PI * s / seg;
          const n = [Math.sin(phi) * Math.cos(th), Math.cos(phi), -Math.sin(phi) * Math.sin(th)];
          vert([n[0] * 0.5, n[1] * 0.5, n[2] * 0.5], n, [s / seg, r / rings]);
        }
      }
      // as rt/src/gfx/mesh.rs: no degenerate triangles at the poles (same counts everywhere)
      for (let r = 0; r < rings; r++) for (let s = 0; s < seg; s++) {
        const a = r * (seg + 1) + s, b = a + seg + 1;
        if (r !== 0) I.push(a, b, a + 1);
        if (r !== rings - 1) I.push(a + 1, b, b + 1);
      }
    } else if (kind === "plane") {
      const n = Math.max(1, detail || 1);
      for (let z = 0; z <= n; z++) for (let x = 0; x <= n; x++) vert([x / n - 0.5, 0, z / n - 0.5], [0, 1, 0], [x / n, z / n]);
      for (let z = 0; z < n; z++) for (let x = 0; x < n; x++) {
        const a = z * (n + 1) + x, b = a + n + 1;
        I.push(a, b, a + 1, a + 1, b, b + 1);
      }
    } else if (kind === "cylinder") {
      const seg = detail > 0 ? Math.max(3, detail) : 32;
      for (let s = 0; s <= seg; s++) {
        const th = 2 * Math.PI * s / seg, n = [Math.cos(th), 0, -Math.sin(th)];
        vert([n[0] * 0.5, -0.5, n[2] * 0.5], n, [s / seg, 1]);
        vert([n[0] * 0.5, 0.5, n[2] * 0.5], n, [s / seg, 0]);
      }
      for (let s = 0; s < seg; s++) { const a = s * 2; I.push(a, a + 2, a + 1, a + 1, a + 2, a + 3); }
      for (const [y, ny] of [[0.5, 1], [-0.5, -1]]) {
        const c = V.length / 8;
        vert([0, y, 0], [0, ny, 0], [0.5, 0.5]);
        for (let s = 0; s <= seg; s++) { const th = 2 * Math.PI * s / seg; vert([Math.cos(th) * 0.5, y, -Math.sin(th) * 0.5], [0, ny, 0], [0.5 + Math.cos(th) * 0.5, 0.5 - Math.sin(th) * 0.5]); }
        for (let s = 0; s < seg; s++) { if (ny > 0) I.push(c, c + 1 + s, c + 2 + s); else I.push(c, c + 2 + s, c + 1 + s); }
      }
    } else return null;
    return { verts: new Float32Array(V), idx: new Uint32Array(I) };
  }
  function imageDims(b) {
    if (b.length > 24 && b[0] === 0x89 && b[1] === 0x50) { const dv = new DataView(b.buffer, b.byteOffset); return [dv.getUint32(16), dv.getUint32(20)]; }
    if (b.length > 4 && b[0] === 0xff && b[1] === 0xd8) {
      let i = 2;
      while (i + 9 < b.length) {
        if (b[i] !== 0xff) { i++; continue; }
        const m = b[i + 1], len = (b[i + 2] << 8) | b[i + 3];
        if (m >= 0xc0 && m <= 0xcf && m !== 0xc4 && m !== 0xc8 && m !== 0xcc) return [(b[i + 7] << 8) | b[i + 8], (b[i + 5] << 8) | b[i + 6]];
        i += 2 + len;
      }
    }
    return null;
  }

  // ------------------------------------------------------------------ preloading (before main)
  async function decodeImage(bytes, mime) {
    if (typeof createImageBitmap === "undefined") return null;
    const blob = new Blob([bytes], { type: mime || "image/png" });
    const bmp = await createImageBitmap(blob, { premultiplyAlpha: "none", colorSpaceConversion: "none" });
    return { w: bmp.width, h: bmp.height, bmp };
  }
  const extOf = (p) => { const m = /\.([a-z0-9]+)$/i.exec(p); return m ? m[1].toLowerCase() : ""; };
  async function gltfImages(path, bytes, fetchBytes) {
    let json, bin = null;
    const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (bytes.length >= 12 && dv.getUint32(0, true) === 0x46546c67) {
      let o = 12;
      while (o + 8 <= bytes.length) {
        const len = dv.getUint32(o, true), type = dv.getUint32(o + 4, true);
        if (type === 0x4e4f534a) json = JSON.parse(new TextDecoder().decode(bytes.subarray(o + 8, o + 8 + len)));
        if (type === 0x004e4942) bin = bytes.subarray(o + 8, o + 8 + len);
        o += 8 + len;
      }
    } else json = JSON.parse(new TextDecoder().decode(bytes));
    if (!json) return;
    const dir = path.includes("/") ? path.slice(0, path.lastIndexOf("/") + 1) : "";
    const buffers = [];
    const buffer = async (i) => {
      if (buffers[i]) return buffers[i];
      const b = (json.buffers || [])[i] || {};
      let data = null;
      if (!b.uri) data = bin;
      else if (b.uri.startsWith("data:")) data = Uint8Array.from(atob(b.uri.slice(b.uri.indexOf(",") + 1)), (c) => c.charCodeAt(0));
      else data = await fetchBytes(normPath(dir + decodeURIComponent(b.uri)));
      return (buffers[i] = data);
    };
    for (const [i, img] of (json.images || []).entries()) {
      try {
        if (img.uri && !img.uri.startsWith("data:")) { await fetchBytes(normPath(dir + decodeURIComponent(img.uri)), true); continue; }
        let data, mime = img.mimeType;
        if (img.uri) { data = Uint8Array.from(atob(img.uri.slice(img.uri.indexOf(",") + 1)), (c) => c.charCodeAt(0)); mime = mime || img.uri.slice(5, img.uri.indexOf(";")); }
        else {
          const bv = json.bufferViews[img.bufferView];
          const b = await buffer(bv.buffer || 0);
          data = b.subarray(bv.byteOffset || 0, (bv.byteOffset || 0) + bv.byteLength);
        }
        const d = await decodeImage(data, mime);
        if (d) images.set(normPath(path) + "#image" + i, d);
      } catch (e) {
        console.warn(`firefly: cannot decode image ${i} of ${path}: ${e.message}`);
      }
    }
  }

  async function preload(files, list, base) {
    filesRef.files = files;
    if (isNode) {
      try { nodeFs = await import("node:fs"); } catch {}
      // Node.js (tests, tools): read the assets from disk next to the module; nothing to draw
      // or play, so no decoding
      if (nodeFs && list) {
        for (const p of list) {
          if (p in files) continue;
          try { files[p] = new Uint8Array(nodeFs.readFileSync(new URL(p, base))); } catch {}
        }
      }
      return;
    }
    if (!list || !list.length) return;
    const ctx = audioCtx();
    const fetchBytes = async (p, alsoDecode) => {
      if (p in files) return files[p];
      const r = await fetch(new URL(p, base));
      if (!r.ok) throw new Error(`cannot fetch ${p}: ${r.status}`);
      const b = new Uint8Array(await r.arrayBuffer());
      files[p] = b;
      if (alsoDecode) await decodeOne(p, b);
      return b;
    };
    let fontN = 0;
    const decodeOne = async (p, b) => {
      const ext = extOf(p);
      try {
        if (["png", "jpg", "jpeg", "gif", "webp", "bmp"].includes(ext)) {
          const d = await decodeImage(b, ext === "jpg" ? "image/jpeg" : "image/" + ext);
          if (d) images.set(normPath(p), d);
        } else if (["wav", "ogg", "mp3", "flac", "m4a"].includes(ext)) {
          if (ctx) {
            const buf = await ctx.decodeAudioData(b.slice().buffer);
            audioData.set(normPath(p), { buffer: buf, duration: buf.duration, channels: buf.numberOfChannels, rate: buf.sampleRate });
          }
        } else if (["ttf", "otf", "woff", "woff2"].includes(ext)) {
          if (typeof FontFace !== "undefined") {
            const fam = "firefly-font-" + fontN++;
            const face = new FontFace(fam, b.slice().buffer);
            await face.load();
            document.fonts.add(face);
            fontFaces.set(normPath(p), fam);
          }
        } else if (ext === "glb" || ext === "gltf") {
          await gltfImages(p, b, fetchBytes);
        }
      } catch (e) {
        console.warn(`firefly: cannot decode asset ${p}: ${e && e.message || e}`);
      }
    };
    await Promise.all(list.map(async (p) => {
      try { await decodeOne(p, await fetchBytes(p)); } catch (e) { console.warn(`firefly: ${e.message}`); }
    }));
    // make sure the built-in font is ready before text is measured
    if (hasDom && document.fonts && document.fonts.ready) await document.fonts.ready;
  }

  return { imports, preload, state: G };
}
