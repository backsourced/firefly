// End-to-end check of examples/chat in headless Chrome against a running server: two browser
// pages connect over WebSocket, each sends a message, both see both messages and the online
// count; a late third page gets the history. Screenshots go to <shots>/chat-*.png.
// Usage: node tests/fullstack/chat.mjs <base url> <screenshot dir>
import path from "node:path";
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const base = process.argv[2];
const shots = path.resolve(process.argv[3] || ".");
const require = createRequire(import.meta.url);
const pw = require(process.env.PLAYWRIGHT_CORE || "playwright-core");
const browser = await pw.chromium.launch({ executablePath: process.env.CHROME || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
const errors = [];

async function open() {
  const p = await browser.newPage({ viewport: { width: 720, height: 560 } });
  p.on("pageerror", (e) => errors.push(String(e)));
  p.on("console", (m) => m.type() === "error" && !/favicon|Failed to load resource/.test(m.text()) && errors.push(m.text()));
  await p.goto(`${base}/`);
  await p.waitForSelector(".ffui");
  return p;
}
const texts = (p) => p.$$eval(".ffui", (els) => els.map((e) => e.innerText).join("\n"));
async function waitFor(p, fn, what) {
  for (let i = 0; i < 100; i++) {
    if (await fn()) return;
    await p.waitForTimeout(100);
  }
  throw new Error(`timed out waiting for ${what}; page shows:\n${await texts(p)}`);
}
async function say(p, name, text) {
  const inputs = p.locator(".ffui input[type=text]");
  await inputs.nth(0).fill(name);
  await inputs.nth(1).fill(text);
  await p.getByRole("button", { name: "Send" }).click();
}

let ok = false;
try {
  const a = await open();
  const b = await open();
  await waitFor(a, async () => (await texts(a)).includes("2 online"), "page A to see 2 online");
  await waitFor(b, async () => (await texts(b)).includes("2 online"), "page B to see 2 online");
  await say(a, "Ada", "Hello from the browser");
  await waitFor(b, async () => (await texts(b)).includes("Ada: Hello from the browser"), "B to receive A's message");
  await say(b, "Bob", "Hi Ada, WebSockets work");
  await waitFor(a, async () => (await texts(a)).includes("Bob: Hi Ada, WebSockets work"), "A to receive B's message");
  assert.equal(await a.locator(".ffui input[type=text]").nth(1).inputValue(), "", "the message field is cleared");
  await a.screenshot({ path: path.join(shots, "chat-1-ada.png") });
  await b.screenshot({ path: path.join(shots, "chat-2-bob.png") });

  const c = await open();
  await waitFor(c, async () => (await texts(c)).includes("3 online"), "page C to see 3 online");
  const t = await texts(c);
  assert.ok(t.includes("Ada: Hello from the browser") && t.includes("Bob: Hi Ada, WebSockets work"), "history for a late joiner");
  await c.close();
  await waitFor(a, async () => (await texts(a)).includes("2 online"), "A to see C leave");
  await a.screenshot({ path: path.join(shots, "chat-3-after-leave.png") });
  assert.deepEqual(errors, [], "no errors in the pages");
  ok = true;
  console.log("ok   chat (browser): two pages chat over WebSocket, presence, history for late joiners");
} catch (e) {
  console.log("FAIL chat (browser): " + (e && e.stack ? e.stack : e));
  if (errors.length) console.log(errors.join("\n"));
} finally {
  await browser.close();
}
process.exit(ok ? 0 : 1);
