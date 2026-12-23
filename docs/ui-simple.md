# Simple windows

A small interface that is drawn again on every frame. For anything larger use the
[component UI](ui.md).

```firefly
int count = 0
ui_app("Counter", 400, 300, ui -> {         // the view runs every frame
    ui.heading("Counter")
    ui.text("Clicked {count} times")
    ui.row(() -> {
        if ui.button("+1") { count += 1 }   // widgets return what the user did
        if ui.button("Reset") { count = 0 }
    })
    Canvas c = ui.canvas(300, 120)          // drawing surface: line, rect, circle, text, plot
    c.clear(rgb(255, 255, 255))
    c.fill_circle(60, 60, 20 + count, rgb(37, 99, 235))
})
```

Widgets: `heading text button checkbox slider text_input select radio progress separator
spacer canvas`, `row`/`column` groups, `dark_mode`, `request_redraw` (animation), `close`.
A real window (winit + softbuffer, X11/Wayland/Windows; software-rendered, own font) or
headless: `FIREFLY_UI_SNAPSHOT=out.png` renders offscreen to a PNG and `FIREFLY_UI_SCRIPT=
"click:+1;type:name=Ada"` drives the UI for tests. See `examples/gui_*.ffx` and
[`docs/ui-protocol.md`](ui-protocol.md) (the runtime contract, also for a future web backend).
