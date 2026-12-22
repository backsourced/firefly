# Firefly UI runtime protocol

Firefly has one immediate-mode UI API (`src/std/ui.ffx`: `ui_app`, `Ui`, `Canvas`, `rgb`).
That library is a thin layer over the `__ui_*` builtins below; a backend implements exactly
this list. The desktop backend lives in `rt/src/gui/` (core: `mod.rs`, window: `desktop.rs`,
rasteriser: `paint.rs`). A browser backend implements the same list against the DOM.

All signatures use Firefly types. At the runtime boundary (`rt_functions!`, C ABI) every
value is an `i64` or `f64`: `bool` is `i64` 0/1, `string` is a pointer to `[len: i64][utf-8 bytes]` (the length is the low 48 bits; the top bits are flags),
`List<string>` is a pointer to `[len][cap][data*][flags]` whose `data` holds string pointers,
`float[]` is a pointer to `[len][f64 x len]`, and a `fn() -> void` closure is a pointer to
`[fnptr, captures...]`, called as `fnptr(closure)`. Colours are `int` `0xRRGGBB`
(higher bits ignored).

## 1. Frame lifecycle

```
__ui_run(title, w, h, view)          // blocks until the app ends
  loop:
    wait for input (or the animation tick, see "re-run rules")
    frame:  begin  ->  view()  ->  end
    re-run the frame while it reported an interaction (at most 4 extra frames)
    paint the last frame's display list
```

* **begin**: clears the widget list, the layout stack (root = one column at the window's
  top-left, inset by a 14 px margin, minus the vertical scroll offset), the canvas list
  and the per-frame flags (`interacted`, `redraw`).
* **view()**: the Firefly closure. Every widget builtin, in call order, (1) allocates its
  rectangle in the current row/column, (2) resolves this frame's input against it,
  (3) records draw commands and (4) returns the interaction result immediately.
* **end**: a mouse press that hit no text field removes keyboard focus; a press that hit
  neither a select nor one of its options closes the open dropdown; Tab moves focus to the
  next text field (in call order, wrapping); Escape clears focus and closes dropdowns;
  per-frame input (press, release, keys) is consumed.

Only the view closure may call widget builtins: calling them outside `__ui_run` is a runtime
error. `__ui_run` inside another running `__ui_run` is a runtime error. After `__ui_run`
returns the program continues (a second `ui_app` opens a new window).

**Re-run rules** (when the view runs):

1. once when the window opens;
2. after every input event batch: pointer move, button press, button release, key, wheel,
   resize. A button press and its release always get separate frames, so a fast click is seen
   as press-then-release;
3. again, immediately and before painting, whenever the previous frame reported an
   *interaction* (button clicked, checkbox toggled, slider value changed, text edited,
   text field newly focused, select/radio choice changed, Tab focus move). Widgets drawn
   earlier in that frame showed stale state, so the frame is recomputed (at most 4 re-runs
   per event, so a view that always interacts cannot hang). Keys queued after a Tab are
   delivered in the following frame(s), so they reach the newly focused field;
4. about 60 times a second while the last frame called `__ui_request_redraw()`.

Otherwise the backend sleeps (no CPU use while idle).

## 2. Layout

Layout is nested flow: a stack of groups, each a **column** (children top to bottom) or a
**row** (children left to right), spacing 8 px. A group's size is the bounding box of its
children; when it ends it is allocated as a single child of its parent. Widgets have
intrinsic sizes (no stretching, no wrapping) except the column separator, which spans to
the window's right margin. Inside a row, text-like items are given the widget height (30 px)
and are centred vertically, so labels line up with buttons. Content taller than the window
scrolls with the mouse wheel. A DOM backend maps groups to `display:flex` boxes
(`flex-direction: column|row; gap: 8px; align-items: flex-start|center`).

## 3. Widget identity

Widgets are identified by their label (`id` for inputs) plus the occurrence count within the
frame: the first `button("OK")` is `OK`, the second `OK#2`, and so on. Sub-items are
`<widget id>/<option text>` (select options and radio buttons). Canvases are `canvas`,
`canvas#2`, .... Identity is what keeps keyboard focus, the pressed widget and the open
dropdown across frames, so a view should create widgets in a stable order. A DOM backend
keys its elements by the same string (reuse the element with the same id in the next frame,
remove elements not seen in a frame).

## 4. Input semantics

* **hover**: pointer inside the widget's rectangle and not covered by an open dropdown list.
* **press** makes the hovered widget *active*. **click** = release while hovering the widget
  that was active. Buttons, checkboxes, radio items and select headers act on click; sliders
  follow the pointer while active (pressing on the track jumps there); text fields take
  focus on press and put the caret at the nearest character.
* **keys** go to the focused text field: printable characters insert at the caret;
  Backspace, Delete, Left, Right, Home, End edit/move; Enter is ignored (single line);
  Tab and Escape as in section 1. Text arrives as committed characters (no IME preedit).

## 5. Builtins

### App

| builtin | signature | semantics |
|---|---|---|
| `__ui_run` | `(string title, int w, int h, fn() -> void view) -> void` | Opens a window of `w`x`h` logical pixels titled `title` and runs frames until the window is closed or `__ui_close()` was called; then returns. Headless when a script is set (`__ui_script` or `FIREFLY_UI_SCRIPT`), `FIREFLY_UI_SNAPSHOT` is set, or `FIREFLY_UI_HEADLESS=1` (section 6). |
| `__ui_script` | `(string script) -> void` | Makes the *next* `__ui_run` headless, driven by `script` (section 6). Takes precedence over `FIREFLY_UI_SCRIPT`. |
| `__ui_request_redraw` | `() -> void` | Run another frame about 1/60 s after this one even without input (animation). Must be called every frame to keep animating. |
| `__ui_close` | `() -> void` | End the app after this frame; `__ui_run` returns. |
| `__ui_set_dark` | `(bool on) -> void` | Select the dark (`true`) or light theme; persists until changed. Applies to the whole frame being built (the background is painted with the theme in effect at the end of the frame). |
| `__ui_is_dark` | `() -> bool` | Current theme. |
| `__ui_time` | `() -> float` | Seconds since `__ui_run` started. Headless: `frame_number / 60` (deterministic). |
| `__ui_width`, `__ui_height` | `() -> int` | Current window size in logical pixels. |

### Layout

| builtin | signature | semantics |
|---|---|---|
| `__ui_begin_row` | `() -> void` | Open a row group at the next position of the current group. |
| `__ui_begin_column` | `() -> void` | Open a column group. |
| `__ui_end_group` | `() -> void` | Close the innermost group and allocate it in its parent. Extra calls are ignored. Groups left open at the end of the frame are discarded. |
| `__ui_separator` | `() -> void` | Column: a 1 px horizontal rule to the right margin (9 px tall). Row: a vertical 1 px rule of widget height. |
| `__ui_spacer` | `(int px) -> void` | Empty space of `px` along the group's direction. |

### Widgets (return the interaction result)

| builtin | signature | semantics |
|---|---|---|
| `__ui_heading` | `(string s) -> void` | Large text (22 px). `\n` separates lines. |
| `__ui_text` | `(string s) -> void` | Body text (15 px). `\n` separates lines. |
| `__ui_button` | `(string label) -> bool` | `true` in the frame in which it was clicked. |
| `__ui_checkbox` | `(string label, bool value) -> bool` | Returns `!value` in the frame in which it was clicked, else `value`. |
| `__ui_slider` | `(string label, float value, float lo, float hi) -> float` | Horizontal slider with the label on its left and the value on its right. While active returns `lo + f * (hi - lo)` for the pointer's fraction `f` in [0, 1] along the track; otherwise `value`. |
| `__ui_text_input` | `(string id, string value) -> string` | One-line text field; `id` is its identity and its placeholder (shown while empty and unfocused). Returns the edited text (a new string) in frames where keys changed it, else `value` itself. |
| `__ui_select` | `(string id, List<string> options, int selected) -> int` | Dropdown showing `options[selected]` (or `id`, dimmed, when `selected` is out of range, e.g. -1). Click opens/closes a list drawn above everything else; clicking an option returns its index and closes the list. Otherwise returns `selected`. |
| `__ui_radio` | `(string id, List<string> options, int selected) -> int` | A column of radio items; returns the index of the clicked item, else `selected`. |
| `__ui_progress` | `(float fraction) -> void` | 240 px progress bar, `fraction` clamped to [0, 1] (NaN = 0). |

### Canvas

`__ui_canvas(int w, int h) -> int` allocates a `w`x`h` drawing surface in the layout and
returns a **handle** valid for the current frame only (0, 1, ... in creation order; using a
handle of an earlier frame is a runtime error). Drawing commands use canvas-local pixel
coordinates (origin top-left, y down), are clipped to the canvas, anti-aliased, painted in
call order, and are not retained: the view redraws the canvas every frame (the canvas is
transparent until drawn on; call `clear` first).

| builtin | signature | semantics |
|---|---|---|
| `__ui_cv_clear` | `(int cv, int color) -> void` | Fill the whole canvas. |
| `__ui_cv_line` | `(int cv, float x1, float y1, float x2, float y2, int color) -> void` | 1.5 px line, round caps. |
| `__ui_cv_rect` | `(int cv, float x, float y, float w, float h, int color) -> void` | 1 px rectangle outline inside (x, y, w, h). |
| `__ui_cv_fill_rect` | `(int cv, float x, float y, float w, float h, int color) -> void` | Filled rectangle. |
| `__ui_cv_circle` | `(int cv, float cx, float cy, float r, int color) -> void` | 1.5 px circle outline. |
| `__ui_cv_fill_circle` | `(int cv, float cx, float cy, float r, int color) -> void` | Filled disc. |
| `__ui_cv_text` | `(int cv, float x, float y, string s, int color) -> void` | 13 px text, top-left of the line box at (x, y). |
| `__ui_cv_polyline` | `(int cv, float[] xs, float[] ys, int color) -> void` | 1.8 px connected segments through `(xs[i], ys[i])` for `i < min(len(xs), len(ys))`. |
| `__ui_cv_mouse_x`, `__ui_cv_mouse_y` | `(int cv) -> float` | Pointer position in canvas coordinates, or `-1.0` when the pointer is not over the canvas (or is covered by a dropdown). |
| `__ui_cv_down` | `(int cv) -> bool` | Left button held with the pointer over the canvas. |

`Canvas.plot`/`plot_in` (data-space plotting) are implemented in Firefly on top of
`__ui_cv_polyline`, so backends need nothing extra.

## 6. Headless runs and scripts

* `FIREFLY_UI_SNAPSHOT=out.png`: no window; run the script (if any) then
  `FIREFLY_UI_FRAMES` frames (default 1), render offscreen at 1x and write a PNG, then
  `__ui_run` returns. Works without a display.
* `FIREFLY_UI_SCRIPT="..."` or `__ui_script("...")`: no window; one frame, then the steps,
  then the extra frames; `__ui_run` returns (so the program can print its state).
* `FIREFLY_UI_HEADLESS=1`: no window, one frame (smoke-testing examples in CI).
* `FIREFLY_UI_TRACE=1` (desktop): print window events to stderr.

Script: steps separated by `;`. Widgets are named by id (`OK#2`) or label (first match);
each step runs the frames it needs and lets the view settle.

| step | meaning |
|---|---|
| `click:<widget>` | move to its centre, press (frame), release (frame) |
| `type:<field>=<text>` | click the field, End, type the characters |
| `key:<k>,<k>,...` | keys to the focused field: a single character, or `Backspace Delete Left Right Home End Enter Tab Escape Space` |
| `select:<select>=<option>` | open the dropdown and click the option |
| `slide:<slider>=<fraction>` | press on the track at `fraction` (0..1) |
| `move:<widget>` or `move:x,y` | move the pointer (hover) |
| `clickat:x,y` | click at window coordinates |
| `frames:N` / `wait:N` | run N more frames (stops early after `close`) |
| `dark` / `light` | set the theme |

Characters `;` `,` `=` cannot appear inside a step's text.

## 7. Notes for a browser backend

* `__ui_run` cannot block a browser tab: it should register `view` and return, then run
  frames from DOM event handlers and `requestAnimationFrame` (when `request_redraw` was
  called). Statements after `ui_app(...)` therefore run immediately on the web; portable
  programs keep all work inside the view.
* Map widgets to elements keyed by identity (`<button>`, `<input type=checkbox>`,
  `<input type=range>`, `<input type=text>`, `<select>`, radio group, `<progress>`,
  `<canvas>` with a 2D context). Feed the DOM's events into the same per-frame model:
  a `click` event makes the next frame's `__ui_button` return `true`; an `input` event makes
  `__ui_text_input`/`__ui_slider` return the element's current value; then run the
  re-run rule. Native focus, IME and accessibility come from the DOM for free.
* Canvas handles index the canvases created in the current frame; draw with
  `CanvasRenderingContext2D` after clearing at the start of each frame.
