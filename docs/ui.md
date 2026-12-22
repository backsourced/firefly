# Apps and websites: the component UI

One UI framework for desktop apps and websites:

* **Desktop:** a GPU-drawn window with flexbox layout.
* **Browser:** real DOM elements with CSS, so pages are selectable, accessible and readable by
  search engines.
* **Server:** the same components render to HTML for a fast first page load, and the browser
  then takes that page over ("hydration").

```firefly
class Counter extends Component {
    State<int> count = state(0)
    View render() {
        return column([
            text("Count: {count.get()}").font_size(20),
            row([
                button("-", () -> count.set(count.get() - 1)),
                primary_button("+", () -> count.set(count.get() + 1))
            ]).gap(8)
        ]).gap(12).padding(24)
    }
}
run_app(new Counter(), title: "Counter")
```

* `firefly run counter.ffx` opens a window.
* `firefly build --target wasm counter.ffx -o web/counter` makes a web page from the same code.
* `firefly new --app myapp` starts a project from a template.
* `firefly new --web mysite` starts a full-stack site (see [fullstack.md](fullstack.md)).

The older immediate-mode `ui_app` API ([ui-protocol.md](ui-protocol.md)) still works. The
component UI is the recommended way for new apps.

## Components and state

* **Components:**
  * A component is a class that extends `Component` and overrides `View render()`.
  * Props are ordinary constructor parameters and fields.
  * Lifecycle hooks are `mounted()`, `unmounted()` and `updated()`.
* **State:** `State<T> x = state(initial)`.
  * `x.get()` reads the value and subscribes the component, so it re-renders when `x.set(v)`
    changes it.
  * `x.peek()` reads without subscribing (use it in event handlers).
  * Only components that read a changed state re-render.
* **Refs:** `Ref<T> r = ref(v)` holds a value that survives re-renders without triggering them.
* **Reconciling:** when a parent re-renders, a child in the same place (same class and key) keeps
  its state. `.key(k)` gives list items stable identities, so reordering moves elements instead
  of rebuilding them. Only the differences reach the screen or the DOM.
* **Lists:**
  * Build a `List<View>` in a loop, or use `for_each(items, item -> key, item -> view)`.
  * Conditional parts are ordinary `if` code; `nothing()` renders nothing.
* **Shared state:** subclass `Store`, declare `State` fields, and share one instance. Every
  component that reads a field updates when it changes.
* **Async data:** `load_json<T>(url, parse)` returns an `Async<T>` with `loading()`, `ready()`,
  `failed()` and `value()`. Components that read it re-render when the data arrives.
  `fetch`/`post_json` callbacks can set state directly.
* **Timers:** `every(ms, f)` and `after(ms, f)` (`cancel_timer`).

## Layout and styling

Views are flexbox boxes, and modifiers chain:

* **Containers:**
  * `column([...])`, `row([...])`, `stack([...])` (children overlaid on each other), and
    `scroll_view(v)`.
  * `.gap(n)`, `.wrap()`, `.justify("between")`, `.align("center")`.
* **Size:**
  * `.width(n)` / `.height(n)`, `.fill_width()`, `.min_width(n)`, `.max_width(n)`.
  * `.grow()` fills free space; `.no_shrink()` keeps the size.
  * `.scroll_y()` makes a scroll container.
  * `.absolute().top(n).left(n)` positions a box absolutely.
* **Box:** `.padding(v, h)`, `.margin_top(n)`, `.background(c)`, `.border(w, c)`, `.radius(n)`,
  `.shadow(...)`, `.opacity(x)`, `.clip()`.
* **Text:** `.font_size(n)`, `.bold()`, `.color(c)`, `.text_align("center")`, `.ellipsis()`,
  `.mono()`.
* **States:** `.hover(s -> s.background(c))`, `.pressed(...)`, `.focused(...)`,
  `.disabled_style(...)`.
* **Reusable styles:** a `Style` value applied with `.style(s)`.
* **Animation:** `.animate(ms)` turns style changes into transitions.
* **Themes:** `theme()` returns the current `Theme` (colours such as `bg`, `surface`, `text`,
  `muted`, `accent`, `danger`, `success`, plus `radius`). Change it with `set_dark(true)` or
  `set_theme(t)`; every component re-renders with the new colours.

Each distinct style becomes one CSS class (`.fXXXX`):

* **In the browser:** the class's rule is inserted into a stylesheet once.
* **On the desktop:** the same declarations go through the built-in CSS subset and the taffy
  flexbox engine, so both sides lay out the same way.

## Widgets

* **Text:** `text`, `heading(s, level)`, `paragraph`, `caption`, `link(text, href)`, `rich`.
* **Buttons:** `button`, `primary_button`, `icon_button`.
* **Inputs:**
  * text: `text_input(state)`, `password_input`, `text_area`; caret, selection and clipboard work
    on the desktop;
  * choices: `checkbox`, `toggle`, `radio_group`, `slider`, `select`;
  * `form([...], on_submit)` submits on Enter.
* **Display:** `progress`, `image(src)`, `icon(name)` (a built-in icon set), `badge`, `card`,
  `divider`, `spacer`.
* **Containers:** `tabs(state, titles, i -> view)`, `split_pane(a, b)`.
* **Overlays:** `modal(open, title, content, actions)`, `toast(msg, kind)`, `tooltip(view, tip)`.
* **Menus:** `menu_bar([menu("File", [menu_item("Save", f, "Ctrl+S"), ...])])` and
  `show_context_menu`.
* **Big data:** `virtual_list(count, row_height, i -> view)` and
  `table(headers, widths, rows, (r, c) -> text)`. Only the visible rows exist, so 10,000 rows
  take about 20 elements.
* **Custom drawing:** `canvas(p -> ...)` gives a `Painter` with `fill_rect`, `round_rect`,
  `line`, `polyline`, `polygon`, `circle` and `text`. This is how charts, editors and game views
  embed in an app.

## Routing (multi-page apps and websites)

```firefly
Router site() {
    return new Router()
        .route("/", p -> new HomePage())
        .route("/blog/:slug", p -> new PostPage(p.get("slug")))
        .not_found(p -> text("No page at {p.path}"))
}
```

* `link(text, "/blog")` and `navigate(path)` change pages without reloading.
* In the browser this uses the History API, so back and forward work.
* `current_path()` returns the current page's path.

## Server-side rendering and hydration

On the server:

* `app.pages(() -> site(), site_paths(), title: "My site")` renders every route of the router to
  HTML with its CSS.
* `app.page("/x", req -> new XPage())` renders a single page.
* `render_to_html(component, path)` returns the HTML directly.

In the browser:

* `run_app(site(), page: true)` adopts the server's elements instead of rebuilding them, then
  runs the app as usual.
* `examples/website/` shows the whole flow: a blog, an about page, and a contact form that is
  validated on the server, all from one shared file.

## Desktop apps

* **Windows:**
  * `open_window(new SettingsWindow())` opens another window; a `Window` subclass sets its title
    and size.
  * `on_close()` can refuse to close.
  * In the browser, extra windows become floating panels.
* **Files:** `open_file((name, content) -> ...)` and `save_file(name, content, path -> ...)`.
  * Linux uses zenity or kdialog (the desktop's own dialogs) and macOS uses osascript.
  * Windows has no native dialogs yet: saving writes the suggested file name in the working
    folder, and opening is not available.
  * The browser uses a file input to open and a download to save.
* **Clipboard:** `clipboard_set(s)` and `clipboard_get()`. On the desktop this uses arboard
  (X11/Wayland, pure Rust); in the browser, the async Clipboard API.
* **Settings:** `storage_get(key)` and `storage_set(key, value)` store small values in a
  settings file, or in `localStorage` in the browser.
* **macOS main thread:** the window system runs on the process's main thread and Firefly code
  runs on its own thread, so windows can open on macOS. Linux uses the same structure, so the
  tests exercise it. It has not been run on a Mac.

## Testing

* **Desktop scripts:** `FIREFLY_UI_SCRIPT="click:Shopping;type:hello;key:Enter;dump"` drives an
  app headless with a virtual clock.
  * Steps include `click`, `dblclick`, `clickat`, `type`, `key`, `scroll`, `drag`, `move`,
    `frames`, `resize`, `window`, `close`, `dialog`, `print` and `dump`.
  * `click:` finds an element by `#id`, text, label or placeholder.
  * `dump` prints the laid-out tree.
* **Desktop snapshots:** `FIREFLY_UI_SNAPSHOT=out.png` renders the window to an image.
* **`test_mount(component)`** renders a component inside a program and returns the operations,
  for unit tests (`tests/programs/app_components.ffx`).
* **`tests/ui.sh`** runs the examples on the desktop and in headless Chrome. That covers the
  notes app, the 10,000-row dashboard table, and the website's server rendering, hydration,
  routing and form.

## Examples

* `examples/notes-app/` is a desktop and web notes app: sidebar, search, editor, menu bar with
  shortcuts, file open/save, and dark mode.
* `examples/dashboard.ffx` shows stat cards, tabs, a slider, a toggle, canvas charts and a
  10,000-row virtual table.
* `examples/website/` is a multi-page site: server-side rendering, hydration, routing, and a
  form posted to the Firefly server with validation.

## Limitations

* Desktop text input supports IME commits, but not inline composition display.
* There is no accessibility tree on the desktop; the browser gets the semantic DOM.
* Menu bars are drawn inside the window, not native OS menus.
* Native file dialogs need zenity or kdialog on Linux, and Windows has none yet.
* The CSS subset on the desktop covers what the style modifiers produce, not arbitrary CSS.
* Styling uses flexbox only, with no grid layout.
