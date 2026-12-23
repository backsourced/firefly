// Runs one example (a compiled Firefly program) and sends back what it printed.
import { load } from './firefly.js';
const ready = {};
onmessage = async ({ data: { id, key, args } }) => {
  let out = '', err = '', cut = false;
  try {
    const mod = await (ready[key] ??= fetch(new URL(key + '.wasm', import.meta.url)).then(r => { if (!r.ok) throw Error('The example could not be loaded.'); return r.arrayBuffer() }).then(b => WebAssembly.compile(b)));
    const app = await load({ wasm: mod, args, files: {}, env: {}, stderr: t => { err += t }, stdout: t => { out += t; if (out.length > 6000) { cut = true; throw Error('cut') } } });
    postMessage({ id, started: true });
    app.main();
  } catch (e) { if (!cut) { delete ready[key]; err += e.message } }
  postMessage({ id, out: cut ? out.slice(0, 6000) + '\n…' : out, err: err.trim() });
};
