// Added to every HTML page while `firefly dev` runs: reloads the page when the project changes,
// swaps style sheets without a reload, and shows compile errors on top of the page.
(() => {
  const from = new URL(document.currentScript.src).origin;
  let box = null, lost = false;
  const clear = () => { box?.remove(); box = null; };
  const show = (text) => {
    clear();
    box = document.createElement("pre");
    box.id = "firefly-error";
    box.textContent = text;
    box.style.cssText = "position:fixed;inset:0;z-index:2147483647;margin:0;padding:32px;overflow:auto;" +
      "background:#1b1d1af2;color:#f3e9dc;font:14px/1.5 ui-monospace,monospace;white-space:pre-wrap;text-align:left";
    box.title = "Click to hide";
    box.onclick = clear;
    document.body.append(box);
  };
  const css = () => {
    for (const old of document.querySelectorAll('link[rel="stylesheet"]')) {
      const url = new URL(old.href);
      if (url.origin !== location.origin) continue;
      url.searchParams.set("firefly", Date.now());
      const fresh = old.cloneNode();
      fresh.href = url;
      fresh.onload = () => old.remove();
      old.after(fresh);
    }
  };
  const events = new EventSource(from + "/events");
  events.onopen = () => { if (lost) location.reload(); };
  events.onerror = () => { lost = true; };
  events.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.kind === "reload") location.reload();
    else if (m.kind === "css") css();
    else if (m.kind === "error") show(m.text);
    else clear();
  };
})();
