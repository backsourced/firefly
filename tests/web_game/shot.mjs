// Runs a game built with `firefly build --target wasm` in headless Chrome (WebGL2 through
// SwiftShader), drives it with a gfx script (?script=...), waits until the script is done
// and saves a screenshot of the canvas.
// Usage: node tests/web_game/shot.mjs <page url> <out.png> [script] [expect-text]
//   expect-text: a substring the program's console output must contain (checked at the end)
// Needs playwright-core (PLAYWRIGHT_CORE=<dir>) and Chrome (CHROME, default /usr/bin/google-chrome).
import { createRequire } from "node:module";
const [url, out, script, expect] = process.argv.slice(2);
const require = createRequire(import.meta.url);
const pw = require(process.env.PLAYWRIGHT_CORE || "playwright-core");
const browser = await pw.chromium.launch({
  executablePath: process.env.CHROME || "/usr/bin/google-chrome",
  args: ["--no-sandbox", "--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist", "--autoplay-policy=no-user-gesture-required"],
});
const page = await browser.newPage({ viewport: { width: 1100, height: 760 }, deviceScaleFactor: 1 });
const errors = [];
const logs = [];
page.on("pageerror", (e) => errors.push(String(e)));
page.on("console", (m) => {
  logs.push(m.text());
  if (m.type() === "error" && !/favicon|Failed to load resource/.test(m.text())) errors.push(m.text());
});
let code = 0;
try {
  const u = new URL(url);
  if (script) u.searchParams.set("script", script);
  const t0 = Date.now();
  await page.goto(u.href);
  await page.waitForFunction(() => document.body.dataset.gameDone === "1" || document.body.dataset.exitCode === "error" || document.body.dataset.exitCode === "1", null, { timeout: 180000, polling: 200 });
  const ms = Date.now() - t0;
  const consoleText = await page.$eval("#console", (e) => e.innerText).catch(() => "");
  const canvas = await page.$("#firefly-game");
  if (!canvas) throw new Error("no game canvas; console:\n" + consoleText);
  await canvas.screenshot({ path: out });
  const info = await page.evaluate(() => {
    const c = document.getElementById("firefly-game");
    const gl = c.getContext("webgl2");
    const dbg = gl && gl.getExtension("WEBGL_debug_renderer_info");
    return { w: c.width, h: c.height, renderer: gl ? gl.getParameter(dbg ? dbg.UNMASKED_RENDERER_WEBGL : gl.RENDERER) : "none" };
  });
  console.log(`ok ${out} ${info.w}x${info.h} in ${ms} ms on ${info.renderer}`);
  if (consoleText.trim()) console.log("program output:\n" + consoleText.trim());
  if (expect && !consoleText.includes(expect)) throw new Error(`program output does not contain '${expect}'`);
  if (errors.length) throw new Error("page errors:\n" + errors.join("\n"));
} catch (e) {
  console.error("FAIL", url, e.message);
  console.error(logs.slice(-20).join("\n"));
  code = 1;
}
await browser.close();
process.exit(code);
