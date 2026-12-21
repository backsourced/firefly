// Load a built program's page (<name>.html) in headless Chrome and compare the console panel
// with an expected-output file.
// Usage: node tests/wasm/browser.mjs <dir> <name> <expected-file>
// Needs `playwright-core` (resolvable from here, or set PLAYWRIGHT_CORE to its directory) and a
// Chrome/Chromium binary (CHROME, default /usr/bin/google-chrome).
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";

const [dir, name, expectedFile] = process.argv.slice(2);
const require = createRequire(import.meta.url);
const pw = require(process.env.PLAYWRIGHT_CORE || "playwright-core");
const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const server = http.createServer((req, res) => {
  const f = path.join(dir, decodeURIComponent(new URL(req.url, "http://x").pathname));
  fs.readFile(f, (err, data) => {
    if (err) return res.writeHead(404).end();
    res.writeHead(200, { "content-type": types[path.extname(f)] || "application/octet-stream" }).end(data);
  });
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${server.address().port}/${name}.html`;
const browser = await pw.chromium.launch({ executablePath: process.env.CHROME || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
try {
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  await page.goto(url);
  await page.waitForFunction(() => document.body.dataset.exitCode !== undefined, null, { timeout: 60000 });
  const code = await page.evaluate(() => document.body.dataset.exitCode);
  const text = await page.evaluate(() => document.getElementById("console").textContent);
  const status = await page.evaluate(() => document.getElementById("status").textContent);
  const expected = fs.readFileSync(expectedFile, "utf8");
  const ua = await browser.version();
  if (code === "0" && text === expected && errors.length === 0) {
    console.log(`browser ok: ${name} in Chrome ${ua} (${status})`);
  } else {
    console.log(`browser FAIL: ${name} exit=${code} errors=${errors.join("; ")}`);
    console.log("--- got ---\n" + text + "\n--- expected ---\n" + expected);
    process.exitCode = 1;
  }
} finally {
  await browser.close();
  server.close();
}
