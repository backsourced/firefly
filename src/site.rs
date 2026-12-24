//! `firefly docs-site [-o site]`: a static documentation website (README + docs/*.md, with a
//! sidebar and client-side search) for any static host (GitHub Pages, Netlify, a folder).
//! `firefly playground [--port N]`: serves that site on 127.0.0.1 plus a playground page that
//! runs Firefly code on this computer (POST /api/run; compile + run with a time limit).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- markdown -> HTML

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Inline markdown: `code`, **bold**, *italic*, [text](url).
fn inline(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '`' {
            if let Some(j) = (i + 1..cs.len()).find(|&j| cs[j] == '`') {
                let code: String = cs[i + 1..j].iter().collect();
                out.push_str(&format!("<code>{}</code>", esc(&code)));
                i = j + 1;
                continue;
            }
        }
        if c == '*' && i + 1 < cs.len() && cs[i + 1] == '*' {
            if let Some(j) = (i + 2..cs.len().saturating_sub(1)).find(|&j| cs[j] == '*' && cs[j + 1] == '*') {
                let t: String = cs[i + 2..j].iter().collect();
                out.push_str(&format!("<strong>{}</strong>", inline(&t)));
                i = j + 2;
                continue;
            }
        }
        if c == '*' && i + 1 < cs.len() && cs[i + 1] != ' ' {
            if let Some(j) = (i + 1..cs.len()).find(|&j| cs[j] == '*') {
                let t: String = cs[i + 1..j].iter().collect();
                out.push_str(&format!("<em>{}</em>", inline(&t)));
                i = j + 1;
                continue;
            }
        }
        if c == '[' {
            if let Some(j) = (i + 1..cs.len()).find(|&j| cs[j] == ']') {
                if cs.get(j + 1) == Some(&'(') {
                    if let Some(k) = (j + 2..cs.len()).find(|&k| cs[k] == ')') {
                        let text: String = cs[i + 1..j].iter().collect();
                        let mut url: String = cs[j + 2..k].iter().collect();
                        // links between docs: docs/x.md -> x.html
                        if url.ends_with(".md") || url.contains(".md#") {
                            url = url.replace("docs/", "").replace(".md", ".html");
                            if url == "README.html" || url == "../README.html" {
                                url = "index.html".into();
                            }
                        }
                        out.push_str(&format!("<a href=\"{}\">{}</a>", esc(&url), inline(&text)));
                        i = k + 1;
                        continue;
                    }
                }
            }
        }
        out.push_str(&esc(&c.to_string()));
        i += 1;
    }
    out
}

fn slug(s: &str) -> String {
    s.to_lowercase().chars().filter_map(|c| if c.is_alphanumeric() { Some(c) } else if c == ' ' || c == '-' { Some('-') } else { None }).collect()
}

/// Markdown subset used by the docs: headings, paragraphs, lists (nested by indent), fenced
/// code, tables, block quotes, rules. Returns (html, [(level, title, anchor)]).
pub fn markdown(md: &str) -> (String, Vec<(usize, String, String)>) {
    let lines: Vec<&str> = md.lines().collect();
    let mut out = String::new();
    let mut toc = Vec::new();
    let mut i = 0;
    let mut para: Vec<String> = Vec::new();
    let flush = |para: &mut Vec<String>, out: &mut String| {
        if !para.is_empty() {
            out.push_str(&format!("<p>{}</p>\n", inline(&para.join(" "))));
            para.clear();
        }
    };
    while i < lines.len() {
        let l = lines[i];
        let t = l.trim_start();
        if t.starts_with("```") {
            flush(&mut para, &mut out);
            let lang = t.trim_start_matches('`').trim();
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                code.push(lines[i]);
                i += 1;
            }
            out.push_str(&format!("<pre class=\"code {}\"><code>{}</code></pre>\n", esc(lang), esc(&code.join("\n"))));
            i += 1;
            continue;
        }
        if t.starts_with('#') {
            flush(&mut para, &mut out);
            let level = t.chars().take_while(|c| *c == '#').count().min(6);
            let title = t[level..].trim();
            let a = slug(title);
            toc.push((level, title.to_string(), a.clone()));
            out.push_str(&format!("<h{level} id=\"{a}\">{}</h{level}>\n", inline(title)));
            i += 1;
            continue;
        }
        if t.starts_with('|') {
            flush(&mut para, &mut out);
            let mut rows: Vec<&str> = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('|') {
                rows.push(lines[i].trim());
                i += 1;
            }
            out.push_str("<table>\n");
            for (k, r) in rows.iter().enumerate() {
                let cells: Vec<&str> = r.trim_matches('|').split('|').map(|c| c.trim()).collect();
                if cells.iter().all(|c| c.chars().all(|ch| ch == '-' || ch == ':')) {
                    continue;
                }
                let tag = if k == 0 { "th" } else { "td" };
                out.push_str("<tr>");
                for c in cells {
                    out.push_str(&format!("<{tag}>{}</{tag}>", inline(c)));
                }
                out.push_str("</tr>\n");
            }
            out.push_str("</table>\n");
            continue;
        }
        let is_item = |s: &str| {
            let u = s.trim_start();
            u.starts_with("* ") || u.starts_with("- ") || (u.chars().next().is_some_and(|c| c.is_ascii_digit()) && u.contains(". ") && u.split(". ").next().is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())))
        };
        if is_item(l) {
            flush(&mut para, &mut out);
            // a list: nested by indentation (2+ spaces)
            let ordered = !(t.starts_with("* ") || t.starts_with("- "));
            let mut stack: Vec<(usize, bool)> = Vec::new();
            while i < lines.len() && (is_item(lines[i]) || (!lines[i].trim().is_empty() && lines[i].starts_with("  ") && !stack.is_empty())) {
                let cur = lines[i];
                let indent = cur.len() - cur.trim_start().len();
                if is_item(cur) {
                    let u = cur.trim_start();
                    let ord = !(u.starts_with("* ") || u.starts_with("- "));
                    let text = if ord { u.splitn(2, ". ").nth(1).unwrap_or("") } else { &u[2..] };
                    while let Some(&(ind, o)) = stack.last() {
                        if indent < ind {
                            out.push_str(if o { "</li></ol>\n" } else { "</li></ul>\n" });
                            stack.pop();
                        } else {
                            break;
                        }
                    }
                    match stack.last() {
                        Some(&(ind, _)) if indent == ind => out.push_str("</li>\n<li>"),
                        _ => {
                            out.push_str(if ord { "<ol>\n<li>" } else { "<ul>\n<li>" });
                            stack.push((indent, ord));
                        }
                    }
                    out.push_str(&inline(text));
                } else {
                    out.push(' ');
                    out.push_str(&inline(cur.trim()));
                }
                i += 1;
            }
            while let Some((_, o)) = stack.pop() {
                out.push_str(if o { "</li></ol>\n" } else { "</li></ul>\n" });
            }
            let _ = ordered;
            continue;
        }
        if t.starts_with('>') {
            flush(&mut para, &mut out);
            let mut q = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                q.push(lines[i].trim_start().trim_start_matches('>').trim());
                i += 1;
            }
            out.push_str(&format!("<blockquote>{}</blockquote>\n", inline(&q.join(" "))));
            continue;
        }
        if t == "---" || t == "***" {
            flush(&mut para, &mut out);
            out.push_str("<hr>\n");
            i += 1;
            continue;
        }
        if t.is_empty() {
            flush(&mut para, &mut out);
        } else {
            para.push(t.to_string());
        }
        i += 1;
    }
    flush(&mut para, &mut out);
    (out, toc)
}

// ---------------------------------------------------------------- site

const CSS: &str = r#"
:root { --bg:#fbfbfd; --fg:#1d1f24; --muted:#667; --line:#e3e5ea; --accent:#e8890c; --code:#f3f4f7; }
@media (prefers-color-scheme: dark) { :root { --bg:#15171c; --fg:#e6e8ee; --muted:#9aa; --line:#2a2e37; --accent:#f5a524; --code:#1f232b; } }
* { box-sizing: border-box; }
body { margin:0; font: 16px/1.6 system-ui, -apple-system, "Segoe UI", sans-serif; background: var(--bg); color: var(--fg); display: flex; }
nav { width: 270px; flex-shrink: 0; height: 100vh; position: sticky; top: 0; overflow-y: auto; border-right: 1px solid var(--line); padding: 20px 16px; }
nav .brand { font-weight: 700; font-size: 20px; margin-bottom: 12px; display: block; color: var(--fg); text-decoration: none; }
nav .brand span { color: var(--accent); }
nav input { width: 100%; padding: 7px 10px; border: 1px solid var(--line); border-radius: 6px; background: var(--bg); color: var(--fg); margin-bottom: 12px; }
nav a { display: block; color: var(--fg); text-decoration: none; padding: 3px 6px; border-radius: 4px; font-size: 14px; }
nav a:hover, nav a.cur { background: var(--code); }
nav .sub { padding-left: 16px; color: var(--muted); font-size: 13px; }
main { flex: 1; max-width: 880px; padding: 28px 40px 80px; min-width: 0; }
h1 { font-size: 32px; margin-top: 0; } h2 { margin-top: 36px; border-bottom: 1px solid var(--line); padding-bottom: 4px; }
a { color: var(--accent); }
code { background: var(--code); padding: 1px 5px; border-radius: 4px; font: 14px ui-monospace, "JetBrains Mono", Menlo, monospace; }
pre.code { background: var(--code); padding: 14px 16px; border-radius: 8px; overflow-x: auto; line-height: 1.45; }
pre.code code { background: none; padding: 0; }
table { border-collapse: collapse; margin: 14px 0; } td, th { border: 1px solid var(--line); padding: 6px 10px; text-align: left; }
blockquote { border-left: 3px solid var(--accent); margin: 12px 0; padding: 4px 14px; color: var(--muted); }
#results a { display: block; padding: 4px 6px; } .kw { color: #c2185b; } .str { color: #2e7d32; } .com { color: var(--muted); }
@media (max-width: 760px) { body { display: block; } nav { width: auto; height: auto; position: static; border-right: 0; border-bottom: 1px solid var(--line); } main { padding: 20px; } }
.pg { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; } .pg textarea, .pg pre { width: 100%; min-height: 420px; font: 14px ui-monospace, Menlo, monospace; padding: 12px; border: 1px solid var(--line); border-radius: 8px; background: var(--code); color: var(--fg); margin: 0; white-space: pre-wrap; }
.pg button { margin: 10px 0; padding: 8px 18px; border: 0; border-radius: 6px; background: var(--accent); color: #111; font-weight: 600; cursor: pointer; }
"#;

/// Firefly keyword highlighting in code blocks (client side, tiny).
const JS: &str = r#"
const KW = new Set('class data value interface enum import private static abstract override extends implements if else while for in match return break continue try catch finally throw throws new this self null true false int float bool string void char List Map Option Result Some None Ok Err let var const async await go'.split(' '));
document.querySelectorAll('pre.code code').forEach(el => {
  const pre = el.parentElement; if (!/firefly|ffx/.test(pre.className) && pre.className.trim() !== 'code') return;
  const src = el.textContent; let html = '', i = 0;
  const esc = s => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  // one pass: comments, strings, words (so inserted markup is never matched again)
  const re = /(\/\/[^\n]*)|("(?:[^"\\\n]|\\.)*")|([A-Za-z_][A-Za-z0-9_]*)/g; let m;
  while ((m = re.exec(src))) {
    html += esc(src.slice(i, m.index)); i = re.lastIndex;
    if (m[1]) html += '<span class="com">' + esc(m[1]) + '</span>';
    else if (m[2]) html += '<span class="str">' + esc(m[2]) + '</span>';
    else html += KW.has(m[3]) ? '<span class="kw">' + m[3] + '</span>' : m[3];
  }
  el.innerHTML = html + esc(src.slice(i));
});
const q = document.getElementById('q'), res = document.getElementById('results');
if (q) q.addEventListener('input', async () => {
  const idx = window.__idx || (window.__idx = await (await fetch('search.json')).json());
  const t = q.value.trim().toLowerCase(); res.innerHTML = '';
  if (t.length < 2) return;
  idx.filter(e => e.t.toLowerCase().includes(t) || e.x.toLowerCase().includes(t)).slice(0, 12)
     .forEach(e => { const a = document.createElement('a'); a.href = e.u; a.textContent = e.t; res.appendChild(a); });
});
"#;

struct Page {
    file: String,
    title: String,
    html: String,
    toc: Vec<(usize, String, String)>,
    text: String,
}

fn page_html(p: &Page, nav: &[(String, String)], playground: bool) -> String {
    let mut n = String::new();
    for (f, t) in nav {
        let cur = if *f == p.file { " class=\"cur\"" } else { "" };
        n.push_str(&format!("<a href=\"{f}\"{cur}>{}</a>\n", esc(&t.replace('`', ""))));
        if *f == p.file {
            for (lvl, title, a) in &p.toc {
                if *lvl == 2 {
                    n.push_str(&format!("<a class=\"sub\" href=\"#{a}\">{}</a>\n", esc(&title.replace('`', ""))));
                }
            }
        }
    }
    if playground {
        n.push_str("<a href=\"playground.html\">▶ Playground</a>\n");
    }
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{} — Firefly</title><style>{CSS}</style></head>\n<body><nav><a class=\"brand\" href=\"index.html\">Fire<span>fly</span></a><input id=\"q\" placeholder=\"Search the docs\" autocomplete=\"off\"><div id=\"results\"></div>\n{n}</nav>\n<main>\n{}\n</main><script>{JS}</script></body></html>\n",
        esc(&p.title),
        p.html
    )
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push(' '),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Build the site into `out`. `root` is the Firefly source folder (README.md, docs/).
pub fn build_site(root: &Path, out: &Path, playground: bool) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut pages: Vec<Page> = Vec::new();
    let mut add = |file: &str, md: &str| {
        let (html, toc) = markdown(md);
        let title = toc.iter().find(|t| t.0 == 1).map(|t| t.1.clone()).unwrap_or_else(|| file.trim_end_matches(".html").to_string());
        pages.push(Page { file: file.to_string(), title, html, toc, text: md.chars().filter(|c| !"#*`|[]()".contains(*c)).collect() });
    };
    let readme = std::fs::read_to_string(root.join("README.md")).map_err(|e| format!("README.md: {e}"))?;
    add("index.html", &readme);
    let order = ["ui", "games", "gfx", "server", "fullstack", "modules", "wasm", "cross", "ui-protocol"];
    let mut docs: Vec<PathBuf> = std::fs::read_dir(root.join("docs")).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect()).unwrap_or_default();
    docs.sort_by_key(|p| {
        let s = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        (order.iter().position(|o| *o == s).unwrap_or(99), s)
    });
    for d in &docs {
        let stem = d.file_stem().unwrap().to_string_lossy().into_owned();
        if let Ok(md) = std::fs::read_to_string(d) {
            add(&format!("{stem}.html"), &md);
        }
    }
    // error code reference
    let mut ex = String::from("# Error codes\n\nRun `firefly explain <code>` for the same text in a terminal.\n\n");
    for e in crate::explain::CODES {
        ex.push_str(&format!("## {}: {}\n\n```\n{}\n```\n\n", e.code, e.title, e.text));
    }
    add("errors.html", &ex);
    let nav: Vec<(String, String)> = pages.iter().map(|p| (p.file.clone(), if p.file == "index.html" { "Overview".to_string() } else { p.title.clone() })).collect();
    let mut search = String::from("[");
    for (k, p) in pages.iter().enumerate() {
        std::fs::write(out.join(&p.file), page_html(p, &nav, playground)).map_err(|e| e.to_string())?;
        for (lvl, t, a) in &p.toc {
            if *lvl <= 3 {
                search.push_str(&format!("{}{{\"t\":{},\"u\":{},\"x\":\"\"}}", if search.len() > 1 { "," } else { "" }, json_str(&format!("{} — {}", t, p.title)), json_str(&format!("{}#{a}", p.file))));
            }
        }
        let snippet: String = p.text.chars().take(4000).collect();
        search.push_str(&format!("{}{{\"t\":{},\"u\":{},\"x\":{}}}", if search.len() > 1 { "," } else { "" }, json_str(&p.title), json_str(&p.file), json_str(&snippet)));
        let _ = k;
    }
    search.push(']');
    std::fs::write(out.join("search.json"), search).map_err(|e| e.to_string())?;
    if playground {
        let pg = Page {
            file: "playground.html".into(),
            title: "Playground".into(),
            html: PLAYGROUND.to_string(),
            toc: vec![],
            text: String::new(),
        };
        std::fs::write(out.join("playground.html"), page_html(&pg, &nav, true)).map_err(|e| e.to_string())?;
    }
    Ok(pages.len())
}

const PLAYGROUND: &str = r#"<h1>Playground</h1>
<p>Write Firefly and press <strong>Run</strong> (or Ctrl+Enter). The code runs on this computer through <code>firefly playground</code>, with a 10-second limit.</p>
<div class="pg"><textarea id="src" spellcheck="false">class Greeter {
    string name
    Greeter(string name) { this.name = name }
    string hello() { return "Hello, {name}!" }
}

data class Point { int x, int y }

print(Greeter("world").hello())
Point p = Point(3, 4)
print(p, sqrt(float(p.x * p.x + p.y * p.y)))
List<int> nums = [1, 2, 3, 4]
print(nums.map(n -> n * n))
</textarea><pre id="out"></pre></div>
<button id="run">Run ▶</button>
<script>
const run = async () => {
  const out = document.getElementById('out'); out.textContent = 'running…';
  try {
    const r = await fetch('/api/run', { method: 'POST', body: document.getElementById('src').value });
    out.textContent = await r.text();
  } catch (e) { out.textContent = 'cannot reach `firefly playground` (' + e + ')'; }
};
document.getElementById('run').onclick = run;
document.getElementById('src').addEventListener('keydown', e => { if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); run(); } });
</script>"#;

fn source_root() -> PathBuf {
    // the Firefly source folder: next to the executable's target/, else the current folder
    if let Ok(me) = std::env::current_exe() {
        for a in me.ancestors() {
            if a.join("README.md").is_file() && a.join("docs").is_dir() {
                return a.to_path_buf();
            }
        }
    }
    PathBuf::from(".")
}

pub fn docs_site(args: &[String]) -> Result<(), String> {
    let out = args.iter().position(|a| a == "-o").and_then(|i| args.get(i + 1)).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("site"));
    let n = build_site(&source_root(), &out, false)?;
    println!("built {n} pages into {}/ (open index.html, or upload the folder to any static host)", out.display());
    Ok(())
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = s.write_all(body);
}

/// The most a program in the playground may print.
const SHOWN: usize = 200_000;

/// What `r` says, at most `SHOWN` bytes of it. The rest is read too, so that the program is not
/// left waiting for somebody to read what it prints.
fn drain(r: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
    std::thread::spawn(move || {
        let (mut out, mut cut, mut buf) = (Vec::new(), false, [0u8; 16384]);
        let Some(mut r) = r else { return (out, cut) };
        while let Ok(n) = r.read(&mut buf) {
            if n == 0 {
                break;
            }
            let room = n.min(SHOWN - out.len());
            out.extend_from_slice(&buf[..room]);
            cut |= room < n;
        }
        (out, cut)
    })
}

fn run_code(src: &str) -> String {
    let dir = match crate::scratch::folder("play") {
        Ok(d) => d,
        Err(e) => return e,
    };
    let out = run_in(&dir, src);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn run_in(dir: &Path, src: &str) -> String {
    let f = dir.join("main.ffx");
    if std::fs::write(&f, src).is_err() {
        return "cannot write a temporary file".into();
    }
    let me = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("firefly"));
    let mut child = match std::process::Command::new(me).arg("run").arg(&f).current_dir(dir).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return format!("cannot start firefly: {e}"),
    };
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let t = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if t.elapsed() > std::time::Duration::from_secs(10) => {
                let _ = child.kill();
                let _ = child.wait();
                return "stopped: the program ran longer than 10 seconds".into();
            }
            _ => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
    let text = |h: std::thread::JoinHandle<(Vec<u8>, bool)>| {
        let (b, cut) = h.join().unwrap_or_default();
        let t = String::from_utf8_lossy(&b).into_owned();
        if cut { t + "\n… (output cut)" } else { t }
    };
    text(out) + &text(err).replace(&f.display().to_string(), "main.ffx")
}

/// One request to the playground.
struct Ask {
    method: String,
    path: String,
    host: String,
    origin: Option<String>,
    len: usize,
}

impl Ask {
    fn read(r: &mut impl BufRead) -> Option<Ask> {
        // no request to this server has a longer head
        let mut r = r.take(64 << 10);
        let mut line = String::new();
        r.read_line(&mut line).ok()?;
        let mut parts = line.split_whitespace();
        let mut a = Ask { method: parts.next()?.into(), path: parts.next()?.into(), host: String::new(), origin: None, len: 0 };
        loop {
            let mut h = String::new();
            if r.read_line(&mut h).ok()? == 0 {
                return None;
            }
            if h.trim().is_empty() {
                return Some(a);
            }
            let Some((k, v)) = h.split_once(':') else { continue };
            let v = v.trim();
            match k.to_ascii_lowercase().as_str() {
                "host" => a.host = v.to_ascii_lowercase(),
                "origin" => a.origin = Some(v.to_ascii_lowercase()),
                "content-length" => a.len = v.parse().unwrap_or(0),
                _ => {}
            }
        }
    }

    /// Does it come from the playground's own pages? Any website that is open in the browser can
    /// send requests to this computer too, and this server runs what it is sent. The browser says
    /// which website asks (`Origin`), and `Host` gives away a name that somebody has pointed at
    /// this computer to look like the same website.
    fn is_ours(&self, port: u16) -> bool {
        let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        let local = hosts.contains(&self.host) || (port == 80 && ["127.0.0.1", "localhost"].contains(&self.host.as_str()));
        local && self.origin.as_ref().is_none_or(|o| o.strip_prefix("http://") == Some(&self.host))
    }

    /// The file it asks for, inside the folder of the pages.
    fn file(&self) -> Option<&str> {
        let name = self.path.split(['?', '#']).next().unwrap_or("").trim_start_matches('/');
        let name = if name.is_empty() { "index.html" } else { name };
        // `C:/…` and `\\server\…` are places of their own on Windows
        let plain = name.split('/').all(|p| !p.is_empty() && !p.starts_with('.') && !p.contains(['\\', ':', '\0']));
        plain.then_some(name)
    }
}

pub fn playground(args: &[String]) -> Result<(), String> {
    let port: u16 = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()).unwrap_or(8090);
    let l = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("port {port}: {e}"))?;
    let port = l.local_addr().map_or(port, |a| a.port());
    let dir = crate::scratch::folder("site")?;
    build_site(&source_root(), &dir, true)?;
    println!("Firefly docs and playground: http://127.0.0.1:{port}/playground.html  (only this computer can connect; Ctrl+C to stop)");
    for s in l.incoming().flatten() {
        let dir = dir.clone();
        std::thread::spawn(move || {
            let mut s = s;
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(20)));
            let Ok(half) = s.try_clone() else { return };
            let mut r = BufReader::new(half);
            let Some(ask) = Ask::read(&mut r) else { return };
            if !ask.is_ours(port) {
                respond(&mut s, "403 Forbidden", "text/plain", b"only the pages of the playground itself can use it");
                return;
            }
            if ask.method == "POST" && ask.path == "/api/run" {
                if ask.len > 1 << 20 {
                    respond(&mut s, "413 Content Too Large", "text/plain", b"the program is longer than 1 MB");
                    return;
                }
                let mut body = vec![0u8; ask.len];
                if r.read_exact(&mut body).is_err() {
                    return;
                }
                let out = run_code(&String::from_utf8_lossy(&body));
                respond(&mut s, "200 OK", "text/plain; charset=utf-8", out.as_bytes());
                return;
            }
            let Some(name) = ask.file() else {
                respond(&mut s, "403 Forbidden", "text/plain", b"forbidden");
                return;
            };
            match std::fs::read(dir.join(name)) {
                Ok(b) => {
                    let ct = if name.ends_with(".json") { "application/json" } else { "text/html; charset=utf-8" };
                    respond(&mut s, "200 OK", ct, &b)
                }
                Err(_) => respond(&mut s, "404 Not Found", "text/plain", b"not found"),
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{markdown, Ask};

    fn ask(head: &str) -> Ask {
        Ask::read(&mut std::io::Cursor::new(head.replace('\n', "\r\n") + "\r\n\r\n")).unwrap()
    }

    #[test]
    fn other_websites_cannot_run_code_in_the_playground() {
        let from = |host: &str, origin: &str| ask(&format!("POST /api/run HTTP/1.1\nHost: {host}{}", if origin.is_empty() { String::new() } else { format!("\nOrigin: {origin}") })).is_ours(8090);
        assert!(from("127.0.0.1:8090", "http://127.0.0.1:8090"));
        assert!(from("localhost:8090", "http://localhost:8090"));
        assert!(from("127.0.0.1:8090", ""));
        assert!(!from("127.0.0.1:8090", "https://evil.example"));
        assert!(!from("127.0.0.1:8090", "null"));
        assert!(!from("127.0.0.1:8090", "http://127.0.0.1:3000"));
        // a name of the attacker's that leads to this computer
        assert!(!from("evil.example:8090", "http://evil.example:8090"));
        assert!(!from("", ""));
    }

    #[test]
    fn the_playground_shows_its_own_pages_only() {
        let file = |p: &str| ask(&format!("GET {p} HTTP/1.1\nHost: x")).file().map(String::from);
        assert_eq!(file("/").as_deref(), Some("index.html"));
        assert_eq!(file("/guide/web.html?x#y").as_deref(), Some("guide/web.html"));
        for p in ["/../a", "/a/../../b", "/C:/Windows/win.ini", "/\\\\server\\share", "/a\\..\\b", "/.git/config", "/a//b"] {
            assert_eq!(file(p), None, "{p}");
        }
    }

    #[test]
    fn markdown_subset() {
        let (h, toc) = markdown("# Title\n\nSome `code` and **bold**.\n\n* a\n  * b\n* c\n\n```firefly\nint x = 1 < 2\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
        assert!(h.contains("<h1 id=\"title\">Title</h1>"));
        assert!(h.contains("<code>code</code>") && h.contains("<strong>bold</strong>"));
        assert!(h.contains("<ul>\n<li>a<ul>\n<li>b</li></ul>\n</li>\n<li>c</li></ul>"), "{h}");
        assert!(h.contains("int x = 1 &lt; 2"));
        assert!(h.contains("<td>1</td>"));
        assert_eq!(toc.len(), 1);
    }
}
