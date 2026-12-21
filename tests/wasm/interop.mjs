// Usage: node tests/wasm/interop.mjs <dir-with-interop.js>
import assert from "node:assert/strict";
import path from "node:path";
import { pathToFileURL } from "node:url";
const dir = path.resolve(process.argv[2]);
const { load } = await import(pathToFileURL(path.join(dir, "interop.js")).href);

let out = "";
const logged = [];
const app = await load({
  imports: { js_scale: (x) => x * 2, js_add: (a, b) => a + b, js_log_int: (v) => logged.push(v) },
  stdout: (t) => (out += t),
  env: { FIREFLY_GC_THRESHOLD: "1" }, // collect at every allocation
});
assert.equal(app.main(), 0);
assert.equal(out, "42 3.0\n0.479425538604203\nmain done\n");
assert.deepEqual(logged, [7]);

assert.equal(app.exports.add(2, 3), 5);
assert.equal(app.exports.add(-7n, 2), -5);
assert.equal(app.exports.hyp(3, 4), 5);
assert.equal(app.exports.greet("wasm"), "Hello, wasm!");
assert.equal(app.exports.greet("Ünïcödé ✓"), "Hello, Ünïcödé ✓!");
assert.equal(app.exports.count_words("a b c d"), 4);
assert.equal(app.exports.is_even(10), true);
assert.equal(app.exports.is_even(7), false);
// strings created by JS survive collections once stored in Firefly data
for (let i = 0; i < 2000; i++) assert.equal(app.exports.remember("item" + i), i + 1);
for (let i = 0; i < 2000; i += 97) assert.equal(app.exports.recall(i), `item${i}/${i}`);
// a missing import is reported when called
const app2 = await load({ imports: {}, stdout: () => {}, stderr: () => {} });
assert.equal(app2.main(), 1);
// low-level helpers
const p = app.newString("raw");
assert.equal(app.readString(p), "raw");
console.log("interop ok");
