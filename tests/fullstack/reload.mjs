// `firefly dev` in headless Chrome: the page reloads when the server, the client or a public
// file changes, a style sheet is swapped without a reload, and compile errors show on the page.
// Usage: node tests/fullstack/reload.mjs <firefly> <empty folder> <port>
import path from "node:path";
import fs from "node:fs";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createRequire } from "node:module";

const [firefly, dir, port] = process.argv.slice(2);
const require = createRequire(import.meta.url);
const pw = require(process.env.PLAYWRIGHT_CORE || "playwright-core");
const file = (n) => path.join(dir, n);
const write = (n, t) => { fs.mkdirSync(path.dirname(file(n)), { recursive: true }); fs.writeFileSync(file(n), t); };
const page = (text) => `import text.*\nServer app = Server()\nint started = unix_time_ms()\n` +
  `app.get("/", r -> Response.html("<html><head><link rel=stylesheet href=/style.css></head><body><h1>${text} {word()}</h1><i>{started}</i></body></html>"))\n` +
  `app.static_dir("/", "public")\napp.listen(parse_int(env("PORT")).unwrap())\n`;
write("server.ffx", page("one"));
write("text.ffx", `string word() { return "word" }\n`);
write("public/style.css", "h1 { color: rgb(1, 2, 3) }\n");

const dev = spawn(firefly, ["dev", "server.ffx", "--port", port], { cwd: dir, stdio: ["ignore", "pipe", "pipe"] });
let log = "";
dev.stdout.on("data", (d) => (log += d));
dev.stderr.on("data", (d) => (log += d));
const browser = await pw.chromium.launch({ executablePath: process.env.CHROME || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
let failed = 0;
try {
  const p = await browser.newPage();
  const until = async (what, fn) => {
    for (let i = 0; i < 100; i++) {
      if (await fn().catch(() => false)) { console.log(`ok   dev: ${what}`); return; }
      await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`${what}\n${(await p.evaluate(() => document.body.innerText).catch(String)).slice(0, 500)}`);
  };
  const text = (s) => p.$eval(s, (e) => e.textContent);
  await until("the page loads", async () => { await p.goto(`http://localhost:${port}/`); return (await text("h1")) === "one word"; });
  await p.waitForTimeout(500);
  write("server.ffx", page("two"));
  await until("a changed server reloads the page", async () => (await text("h1")) === "two word");
  await p.waitForTimeout(500);
  await p.evaluate(() => (window.same = true));
  write("public/style.css", "h1 { color: rgb(9, 8, 7) }\n");
  await until("a changed style sheet is swapped", async () => (await p.$eval("h1", (e) => getComputedStyle(e).color)) === "rgb(9, 8, 7)");
  assert.equal(await p.evaluate(() => window.same), true, "the page was reloaded for a style sheet");
  const started = await text("i");
  write("text.ffx", `string word() { return 5 }\n`);
  await until("a compile error shows on the page", async () => (await text("#firefly-error")).includes("text.ffx:1"));
  assert.equal(await p.evaluate(() => fetch("/").then((r) => r.text()).then((t) => t.includes("two word"))), true, "the old server should keep running");
  write("text.ffx", `string word() { return "again" }\n`);
  await until("the fixed program replaces it", async () => (await text("h1")) === "two again" && !(await p.$("#firefly-error")));
  assert.notEqual(await text("i"), started);
  const before = await text("i");
  await p.waitForTimeout(500);
  await p.evaluate(() => (window.same = true));
  write("public/picture.svg", "<svg/>");
  await until("a new public file reloads the page", async () => !(await p.evaluate(() => window.same)));
  await until("without a restart of the server", async () => (await text("i")) === before);
} catch (e) {
  console.log("FAIL dev:", e.message, "\n" + log);
  failed = 1;
}
await browser.close();
dev.kill("SIGINT");
process.exit(failed);
