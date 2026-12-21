// End-to-end check of examples/fullstack-todo in headless Chrome against a running server:
// load the page, add two to-dos, toggle one, delete one, reload and check that the state
// persisted (SQLite on the server). Screenshots go to <shots>/fullstack-*.png.
// Usage: node tests/fullstack/browser.mjs <base url> <screenshot dir>
// Needs playwright-core (or PLAYWRIGHT_CORE=<dir>) and Chrome (CHROME, default /usr/bin/google-chrome).
import path from "node:path";
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const base = process.argv[2];
const shots = path.resolve(process.argv[3] || ".");
const require = createRequire(import.meta.url);
const pw = require(process.env.PLAYWRIGHT_CORE || "playwright-core");
const browser = await pw.chromium.launch({ executablePath: process.env.CHROME || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
const p = await browser.newPage({ viewport: { width: 760, height: 640 } });
const errors = [];
p.on("pageerror", (e) => errors.push(String(e)));
p.on("console", (m) => m.type() === "error" && !/favicon|Failed to load resource/.test(m.text()) && errors.push(m.text()));

const labels = () => p.$$eval(".ffui label", (ls) => ls.map((l) => `${l.querySelector("input").checked ? "[x]" : "[ ]"} ${l.textContent.trim()}`));
const texts = () => p.$$eval(".ffui", (els) => els.map((e) => e.innerText).join("\n"));
async function waitFor(fn, what) {
  for (let i = 0; i < 100; i++) {
    if (await fn()) return;
    await p.waitForTimeout(100);
  }
  throw new Error(`timed out waiting for ${what}; page shows:\n${await texts()}`);
}
async function add(title) {
  const input = p.locator(".ffui input[type=text]");
  await input.click();
  await input.fill(title);
  await p.getByRole("button", { name: "Add" }).click();
  await waitFor(async () => (await labels()).some((l) => l.endsWith(title)), `'${title}' to appear`);
}

let ok = false;
try {
  await p.goto(`${base}/`);
  await p.waitForSelector(".ffui");
  await waitFor(async () => !(await texts()).includes("loading"), "the first load");
  assert.deepEqual(await labels(), [], "starts empty");
  await add("Buy milk");
  await add("Write the docs");
  assert.equal(await p.locator(".ffui input[type=text]").inputValue(), "", "the field is cleared");
  await p.screenshot({ path: path.join(shots, "fullstack-1-added.png") });

  await p.getByLabel("Buy milk").click();
  await waitFor(async () => (await labels()).includes("[x] Buy milk"), "the toggle");
  await waitFor(async () => (await texts()).includes("1 of 2 left"), "the counter");
  await add("Temporary");
  const del = (await p.$$eval(".ffui button", (bs) => bs.map((b) => b.textContent))).filter((t) => t.startsWith("Delete")).pop();
  await p.getByRole("button", { name: del }).click();
  await waitFor(async () => !(await labels()).some((l) => l.endsWith("Temporary")), "the delete");
  await p.screenshot({ path: path.join(shots, "fullstack-2-toggled.png") });

  await p.reload();
  await p.waitForSelector(".ffui");
  await waitFor(async () => (await labels()).length === 2, "the reloaded list");
  assert.deepEqual(await labels(), ["[x] Buy milk", "[ ] Write the docs"], "state persisted on the server");
  assert.ok((await texts()).includes("1 of 2 left"));
  await p.screenshot({ path: path.join(shots, "fullstack-3-reloaded.png") });
  assert.deepEqual(errors, [], "no page errors");
  ok = true;
  console.log("ok   fullstack-todo (browser: add, toggle, delete, reload)");
} catch (e) {
  console.log(`FAIL fullstack-todo: ${e.message}`);
  if (errors.length) console.log(errors.join("\n"));
  await p.screenshot({ path: path.join(shots, "fullstack-fail.png") }).catch(() => {});
}
await browser.close();
process.exit(ok ? 0 : 1);
