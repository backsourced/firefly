// Drive the GUI examples (built for wasm) in headless Chrome: click, type, select, slide, and
// check what the Firefly view shows. Screenshots go to <dir>/<name>.png.
// Usage: node tests/wasm/gui_browser.mjs <dir with gui_counter/gui_form/gui_plot .html/.js/.wasm>
// Needs playwright-core (or PLAYWRIGHT_CORE=<dir>) and Chrome (CHROME, default /usr/bin/google-chrome).
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const dir = path.resolve(process.argv[2]);
const require = createRequire(import.meta.url);
const pw = require(process.env.PLAYWRIGHT_CORE || "playwright-core");
const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const server = http.createServer((req, res) => {
  const f = path.join(dir, decodeURIComponent(new URL(req.url, "http://x").pathname));
  fs.readFile(f, (err, data) => (err ? res.writeHead(404).end() : res.writeHead(200, { "content-type": types[path.extname(f)] || "application/octet-stream" }).end(data)));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}`;
const browser = await pw.chromium.launch({ executablePath: process.env.CHROME || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
let failed = false;
async function page(name, test) {
  const p = await browser.newPage({ viewport: { width: 760, height: 720 } });
  const errors = [];
  p.on("pageerror", (e) => errors.push(String(e)));
  p.on("console", (m) => m.type() === "error" && !/favicon|Failed to load resource/.test(m.text()) && errors.push(m.text()));
  try {
    await p.goto(`${base}/${name}.html`);
    await p.waitForSelector(".ffui");
    await test(p);
    assert.deepEqual(errors, []);
    await p.screenshot({ path: path.join(dir, `${name}.png`) });
    console.log(`ok   ${name} (browser)`);
  } catch (e) {
    failed = true;
    console.log(`FAIL ${name}: ${e.message}`);
    await p.screenshot({ path: path.join(dir, `${name}.png`) }).catch(() => {});
  }
  await p.close();
}
const text = (p) => p.locator(".ffui").innerText();

await page("gui_counter", async (p) => {
  assert.match(await text(p), /Clicked 0 times/);
  for (let i = 0; i < 3; i++) await p.getByRole("button", { name: "+1" }).click();
  await p.getByRole("button", { name: "-1" }).click();
  assert.match(await text(p), /Clicked 2 times/);
  assert.equal(await p.locator("progress").evaluate((e) => e.value), 0.2);
  await p.getByLabel("Dark mode").check();
  assert.equal(await p.locator(".ffui").evaluate((e) => e.classList.contains("dark")), true);
  await p.getByRole("button", { name: "+1" }).click();
  assert.match(await text(p), /Clicked 3 times/);
});

await page("gui_form", async (p) => {
  await p.getByRole("button", { name: "Submit" }).click();
  assert.match(await text(p), /Please enter your name\./);
  await p.getByPlaceholder("Your name").fill("Ada Lovelace");
  await p.getByPlaceholder("Email").fill("ada@example.com");
  await p.getByRole("button", { name: "Submit" }).click();
  assert.match(await text(p), /Please choose a country\./);
  await p.locator("select").selectOption("United Kingdom");
  await p.getByLabel("Team").check();
  await p.getByRole("button", { name: "Submit" }).click();
  assert.match(await text(p), /Welcome, Ada Lovelace! Plan: Team, country: United Kingdom\./);
  // the program clears the fields: the DOM must follow the program's state
  await p.getByRole("button", { name: "Clear" }).click();
  assert.equal(await p.getByPlaceholder("Your name").inputValue(), "");
  await p.getByPlaceholder("Your name").fill("Grace");
  assert.equal(await p.getByPlaceholder("Your name").inputValue(), "Grace");
});

await page("gui_plot", async (p) => {
  const t0 = await text(p);
  assert.match(t0, /ζ = 0\.15 \(underdamped\)/);
  // drag the damping slider to the right end
  const s = p.locator(".ffslider input").first();
  await s.fill("1000");
  assert.match(await text(p), /ζ = 1\.00 \(critically damped\)/);
  await s.fill("150");
  // the canvas has been drawn on: count distinct colours in it
  const colours = await p.locator("canvas").evaluate((c) => {
    const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
    const set = new Set();
    for (let i = 0; i < d.length; i += 4 * 7) set.add((d[i] << 16) | (d[i + 1] << 8) | d[i + 2]);
    return set.size;
  });
  assert.ok(colours > 10, `canvas looks empty (${colours} colours)`);
  // animation: the frame loop keeps running while request_redraw() is called
  await p.getByLabel("Animate").check();
  const snap = () => p.locator("canvas").evaluate((c) => c.toDataURL());
  const a = await snap();
  await p.waitForTimeout(300);
  assert.notEqual(await snap(), a);
});

await browser.close();
server.close();
process.exitCode = failed ? 1 : 0;
