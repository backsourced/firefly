#!/usr/bin/env bash
# Opens real windows (the other suites draw without one): a 2D game, a component UI and an immediate-mode UI.
# Each runs for a moment and ends by itself. Needs a desktop; on Linux without one, Xvfb.
set -u
cd "$(dirname "$0")/.."
FF=$PWD/target/release/firefly
OUT=$(mktemp -d); trap 'rm -rf "$OUT"' EXIT
unset FIREFLY_UI_HEADLESS FIREFLY_GFX_HEADLESS FIREFLY_GFX_SCRIPT FIREFLY_UI_SCRIPT
if [ "$(uname -s)" = Linux ] && [ -z "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]; then
  command -v Xvfb >/dev/null || { echo "skip window: no display and no Xvfb"; exit 0; }
  Xvfb -displayfd 3 -screen 0 1280x800x24 3>"$OUT/display" 2>/dev/null & X=$!
  trap 'kill $X 2>/dev/null; rm -rf "$OUT"' EXIT
  for _ in $(seq 100); do [ -s "$OUT/display" ] && break; sleep 0.1; done
  export DISPLAY=:$(cat "$OUT/display")
fi
cat > "$OUT/game.ffx" <<'P'
class G extends Game {
    int n = 0
    void update(float dt) { n += 1; if n == 40 { quit() } }
    void draw(Renderer r) { r.clear(Color.rgb(20, 30, 60)); r.rect(Vec2(10.0, 10.0), Vec2(50.0, 20.0), Color.rgb(250, 200, 60)) }
}
var g = G()
run_game(g)
print("game ended after {if g.n >= 40 { "40 updates" } else { "too few updates" }}")
P
cat > "$OUT/ui.ffx" <<'P'
class Counter extends Component {
    State<int> clicks = state(0)
    View render() { return column([text("clicks: {clicks.get()}"), button("More", () -> clicks.update(n -> n + 1))]) }
}
var c = Counter()
string got = ""
after(800, () -> { c.clicks.set(1) })
after(1000, () -> fetch("http://127.0.0.1:1/", r -> { got = "request answered" }))
after(6000, () -> { quit_app() })   // Windows takes 2 s to refuse a connection
run_app(c, title: "Window test")
print("ui ended, state {c.clicks.peek()}, {got}")
P
cat > "$OUT/old_ui.ffx" <<'P'
int frames = 0
ui_app("Window test", 300, 200, ui -> {
    ui.text("frame {frames}")
    frames += 1
    if frames == 1 { fetch("http://127.0.0.1:1/", r -> ui.close()) }
})
print("ui_app ended")
P
fail=0
try() { # name, expected line
  "$FF" build "$OUT/$1.ffx" -o "$OUT/$1" >"$OUT/$1.log" 2>&1 || { echo "FAIL build $1"; cat "$OUT/$1.log"; fail=1; return; }
  if { TIMEFORMAT='%U %S'; time timeout 90 "$OUT/$1" >"$OUT/$1.log" 2>&1; } 2>"$OUT/$1.time" && grep -qF "$2" "$OUT/$1.log"; then echo "ok   $1: $2"; else echo "FAIL $1 (status $?)"; cat "$OUT/$1.log"; fail=1; fi
}
try game "game ended after 40 updates"
try ui "ui ended, state 1, request answered"
try old_ui "ui_app ended"
# a window with nothing to do sleeps (it once took most of a processor core)
used=$(tail -1 "$OUT/ui.time" | awk '{printf "%d", ($1 + $2) * 1000}')
if [ "$used" -lt 1500 ]; then echo "ok   an idle window sleeps ($used ms of processor time in 6 s)"; else echo "FAIL an idle window is busy: $used ms in 6 s"; fail=1; fi
[ $fail = 0 ] && echo "window: all passed" || { echo "window: FAILED"; exit 1; }
