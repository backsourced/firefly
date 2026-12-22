// Browser checks of the component UI (tests/ui.sh). Usage:
//   node tests/ui/web.mjs <base url> <out dir>
// Expects notes.html and dash.html at <base url> (built with --target wasm) and, if SITE is set,
// the examples/website server at $SITE.
import { createRequire } from "node:module";
const require = createRequire(import.meta.url);
const pw = require(process.env.PLAYWRIGHT_CORE || "playwright-core");
const [base, out] = process.argv.slice(2);
const b = await pw.chromium.launch({ executablePath: process.env.CHROME || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
let fail = 0;
const check = (ok, what) => { console.log((ok ? "ok   " : "FAIL ") + what); if (!ok) fail = 1; };
async function page(url, w = 1000, h = 760) {
  const p = await b.newPage({ viewport: { width: w, height: h } });
  p.errs = [];
  p.on("pageerror", (e) => p.errs.push(String(e)));
  p.on("console", (m) => { if (m.type() === "error" && !/Failed to load resource/.test(m.text())) p.errs.push(m.text()); });
  await p.goto(url);
  await p.waitForTimeout(1500);
  return p;
}
const bold = (p, text) => p.getByText(text, { exact: true }).first().evaluate((e) => getComputedStyle(e).fontWeight);

// notes: list, selection, search, dark mode via the menu, styles applied
{
  const p = await page(base + "/notes.html", 900, 600);
  check((await p.innerText("body")).includes("Welcome to Notes"), "notes: renders the note list");
  check(Number(await bold(p, "Shopping")) >= 600, "notes: component styles beat the base CSS (bold titles)");
  await p.getByText("Shopping", { exact: true }).first().click();
  await p.waitForTimeout(300);
  check((await p.inputValue("textarea")).includes("coffee"), "notes: selecting a note shows it in the editor");
  await p.getByPlaceholder("Search notes").fill("idea");
  await p.waitForTimeout(300);
  const t = await p.innerText("body");
  check(t.includes("Ideas") && !t.includes("Shopping"), "notes: search filters the list");
  await p.getByText("View", { exact: true }).first().click();
  await p.getByText("Dark mode", { exact: true }).first().click();
  await p.waitForTimeout(300);
  const bg = await p.evaluate(() => { const e = document.querySelector("[data-ff]") || document.body; return getComputedStyle(e).backgroundColor; });
  check(/rgb\((\d+)/.exec(bg) && Number(/rgb\((\d+)/.exec(bg)[1]) < 80, "notes: View > Dark mode switches the theme (" + bg + ")");
  await p.screenshot({ path: out + "/notes.png" });
  check(p.errs.length === 0, "notes: no page errors " + JSON.stringify(p.errs));
}

// dashboard: tabs, a 10,000-row virtual table
{
  const p = await page(base + "/dash.html");
  await p.getByText("Jobs", { exact: true }).first().click();
  await p.waitForTimeout(500);
  const r = await p.evaluate(async () => {
    const sc = [...document.querySelectorAll("[role=table] *")].find((e) => getComputedStyle(e).overflowY === "auto");
    if (!sc) return null;
    const h = sc.clientHeight;
    sc.scrollTop = sc.scrollHeight;
    await new Promise((r) => setTimeout(r, 400));
    const rows = sc.firstElementChild.children;
    return { h, rows: rows.length, last: rows[rows.length - 1].innerText.split("\n")[0], nodes: document.querySelectorAll("*").length };
  });
  check(r && r.h > 200 && r.h < 400, "dashboard: the table has its height (" + (r && r.h) + "px)");
  check(r && r.rows < 40 && r.last === "10000", "dashboard: virtual list renders only visible rows (" + JSON.stringify(r) + ")");
  await p.screenshot({ path: out + "/dashboard.png" });
  check(p.errs.length === 0, "dashboard: no page errors " + JSON.stringify(p.errs));
}

// website: server-side rendering, hydration, client routing, form validation and posting
if (process.env.SITE) {
  const site = process.env.SITE;
  const html = await (await fetch(site + "/blog")).text();
  check(html.includes("data-ff-ssr") && html.includes("Components with state"), "website: /blog is rendered on the server");
  const p = await page(site + "/");
  let reloads = 0;
  p.on("load", () => reloads++);
  await p.getByText("Blog", { exact: true }).first().click();
  await p.waitForTimeout(600);
  check(p.url().endsWith("/blog") && reloads === 0, "website: links navigate in the page (History API)");
  await p.getByText("Contact", { exact: true }).first().click();
  await p.waitForTimeout(600);
  await p.getByRole("button").filter({ hasText: /send/i }).first().click();
  await p.waitForTimeout(500);
  check((await p.innerText("body")).includes("Please enter your name"), "website: the form validates");
  const border = await p.$eval("#name", (e) => getComputedStyle(e).borderTopWidth);
  check(border === "1px", "website: inputs styled after client navigation (border " + border + ")");
  await p.fill("#name", "Ada");
  await p.fill("#email", "ada@example.com");
  await p.fill("#message", "Hello from the test");
  await p.getByRole("button").filter({ hasText: /send/i }).first().click();
  await p.waitForTimeout(1200);
  check((await p.innerText("body")).includes("Thanks, Ada"), "website: the form posts to the server");
  await p.goBack();
  await p.waitForTimeout(500);
  check(p.url().endsWith("/blog"), "website: back button returns to /blog");
  await p.screenshot({ path: out + "/website.png" });
  check(p.errs.length === 0, "website: no page errors " + JSON.stringify(p.errs));
}
await b.close();
process.exit(fail);
