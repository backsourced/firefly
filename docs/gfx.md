# Firefly game engine (`std/gfx.ffx`)

A GPU engine for 2D and 3D games: window + game loop + input, a batched 2D renderer and a
forward-lit 3D renderer, built on [wgpu](https://wgpu.rs) (Vulkan on Linux/Windows/Android,
Metal on macOS, DX12 on Windows). Graphics drivers are loaded at run time, so executables need
no extra system libraries, and programs that never call `run_game` do not touch them.

```firefly
class Hello extends Game {
    Vec2 pos = Vec2(100.0, 200.0)
    Hello() { title = "Hello"; width = 800; height = 450 }
    void update(float dt) { pos.x += keys.axis("Left", "Right") * 200.0 * dt }
    void draw(Renderer r) {
        r.clear(Color::hex(0x202830))
        r.rect(pos, Vec2(40.0, 40.0), Color::hex(0xFFCC00))
        r.text("Hello, games", Vec2(20.0, 20.0), 24.0, Color::white())
    }
}
run_game(new Hello())
```

The API uses the value types of `std/math3d.ffx`: positions/sizes/directions are `Vec2` /
`Vec3`, rotations `Quat`, matrices `Mat4`, colours `Color` (`Color::hex(0xFF8800)`,
`Color::rgb(255, 136, 0)`, `Color::rgba(..., 128)`, `Color::parse("#ff8800")`, `c.with_alpha(0.5)`,
`a.lerp(b, t)`). They are stored inline and allocate nothing, so per-frame maths is cheap.

Examples: `examples/game2d.ffx` (a playable pixel-art game: movement, sprites from generated
textures, AABB collisions, score HUD) and `examples/game3d.ffx` (lit scene with shadows, orbit
and fly cameras, a scene graph, instancing, transparency, physics-y balls, HUD).

## 1. The game loop

Subclass `Game`, set window options in the constructor, override the hooks:

| hook | when |
|---|---|
| `start()` | once, after the window opened (load textures, build scenes) |
| `update(float dt)` | every `fixed_dt` seconds (default 1/60), `dt == fixed_dt` |
| `draw(Renderer r)` | once per displayed frame |
| `stop()` | after the last frame |

`run_game(game)` opens the window and runs: poll input → run as many fixed updates as the
elapsed time calls for (at most 8 per frame; the rest is dropped so a slow machine slows down
instead of spiralling) → `draw` → present. `game.alpha` (0..1) is how far the clock is between
the last update and the next, for interpolated drawing. The loop ends when the window closes or
`quit()` is called; `run_game` then returns, so code after it runs (and can open another game).

Window options (fields of `Game`): `title`, `width`, `height` (logical pixels), `vsync`
(default on), `fullscreen` (borderless), `resizable`, `msaa` (4 or 1), `virtual_width` /
`virtual_height` (a fixed game resolution scaled to fit with black bars; mouse coordinates are
mapped into it), `pixel_art` (crisp textures, integer scaling, camera snapped to pixels),
`fixed_dt`. At run time: `set_title`, `set_fullscreen`, `set_vsync`, `screen_width()` /
`screen_height()` (game coordinates), `dpi_scale()`, `time()`, `fps()`, `frame()`,
`stat(name)` (`draw_calls`, `sprites`, `triangles`, `meshes`, `commands`, `passes`, `textures`,
`gpu`), `gpu_name()`.

**DPI**: everything is in logical pixels; the GPU renders at physical resolution, and text is
rasterised at the physical size so it stays sharp.

## 2. Input

`keys` (`Keyboard`), `mouse` (`Mouse`) and `gamepad(i)` (`Gamepad`) on `Game`.

* `keys.down("W")` held · `keys.pressed("Space")` went down since the previous update ·
  `keys.released(k)` · `keys.axis("Left", "Right")` → -1/0/+1 · `keys.vector("A", "D", "W", "S")` → `Vec2` · `keys.text()` typed text since
  the previous update (layout and shift applied). Keys are **physical** (WASD works on AZERTY).
  Names: `A`–`Z`, `0`–`9`, `Space Enter Escape Tab Backspace Delete Insert Home End PageUp
  PageDown Left Right Up Down LShift RShift LCtrl RCtrl LAlt RAlt LSuper RSuper F1`–`F12 Minus
  Equal LeftBracket RightBracket Backslash Semicolon Quote Backquote Comma Period Slash
  Num0`–`Num9 NumAdd NumSubtract NumMultiply NumDivide NumEnter NumDecimal CapsLock`, and
  `Shift`, `Ctrl`, `Alt`, `Super` for either side. Unknown names are a runtime error.
* `mouse.position()` / `x()` / `y()` (game coordinates), `delta()` (movement since the previous
  update; works while locked), `wheel()`, `wheel_x()`, `down(b)/pressed(b)/released(b)` with buttons 0 left,
  1 right, 2 middle, 3 back, 4 forward; `left()`, `right()`, `clicked()`; `show()`, `hide()`,
  `lock()` (hidden + confined, for mouse look).
* `gamepad(i)`: `connected()`, `name()`, `down/pressed/released("A")` (also `B X Y LB RB LT RT
  Back Start Guide LStick RStick DPadUp DPadDown DPadLeft DPadRight`, and the aliases `South
  East West North Cross Circle Square Triangle L1 R1 L2 R2 Select Up Down Left Right`),
  `left_stick()` / `right_stick()` (`Vec2`), `axis("LeftX")` (`LeftX LeftY RightX RightY` in -1..1 with a dead zone, `LT RT` in 0..1).
  `gamepad_count()`. Linux reads evdev (`/dev/input/event*`) directly — no libraries, hot-plug
  rescans every 2 s; the user needs read access to the device (desktop sessions grant it).
  Windows/macOS: no gamepads yet (count 0). (`gilrs` was not used: it needs libudev at link
  time on Linux, which would break the "no new system libraries" rule.)

**Edges are per update, not per frame**: a key press is `pressed` in exactly one `update` even
if several frames are drawn between updates or several updates run in one frame. Read input in
`update`, not in `draw`.

## 3. 2D drawing (`Renderer`)

Coordinates are pixels from the top-left, y down, angles in radians (clockwise on screen).
Most calls have a `Vec2` form and a plain-float convenience overload (`rect(x, y, w, h, c)`).

| call | |
|---|---|
| `clear(Color)` | clear the screen / current render target |
| `image(tex, pos)` · `image(tex, pos, size[, tint])` | whole texture, top-left at `pos` |
| `sprite(tex, center[, rotation, scale[, tint]])` | whole texture centred on a point |
| `image_region(tex, src_pos, src_size, pos, size[, tint])` | part of a texture (atlas) |
| `draw(Sprite s)` | `Sprite`: `texture`, `position`, region `sx sy sw sh` / `region(...)`, `scale` (Vec2), `rotation`, `origin` (0..1, default centre), `tint`, `flip_x flip_y`, `size()` |
| `rect(pos, size, c)`, `rect_rotated(center, size, angle, c)`, `rect_outline(pos, size, thickness, c)` | |
| `circle(center, r, c)`, `circle_outline(center, r, thickness, c)` | anti-aliased |
| `line(a, b, width, c)` | |
| `polygon(Vec2[] points, c)` | any simple polygon (ear clipping) |
| `text(s, pos, size, c)` · `text(Font f, s, pos, size, c)` · `text_width(s, size)` | top-left anchored, `\n` for lines |
| `layer(z)` | later layers draw on top (stable within a layer) |
| `blend(Blend.ALPHA / ADD / MULTIPLY / NONE)` | |
| `camera(Camera2D c)` · `screen()` | world camera (`position` = centre, `zoom`, `rotation`, `follow(target, t)`) / back to screen pixels for HUDs |
| `begin_target(rt)` … `end_target()` · `to_target(rt, () -> {...})` | render to texture (`new RenderTarget(w, h)`, then draw it like any texture) |

Resources: `Texture.load("hero.png")` (PNG/JPEG), `Texture.from_colors(w, h, Color[])`,
`Texture.from_pixels(w, h, int[])` (packed ints, `Texture.pixel(color)`), `width()/height()/size()`,
`smooth(false)` (nearest filtering); `SpriteSheet(tex, cell_w, cell_h)` with `sprite(i)` /
`set_frame(sprite, i)` for atlases and animation strips; `Font.load("x.ttf")`, `Font.builtin()`
(embedded DejaVu Sans subset: Latin, Greek, Cyrillic, symbols), `font.measure(s, size)`.

**Batching**: every 2D primitive is one instance of a unit quad (circles are quads with an
analytic edge in the fragment shader; polygons are triangles). Consecutive primitives with the
same texture, camera, layer and blend mode become one instanced draw call, and the per-layer
sort is stable, so a frame of 30 000 sprites from one atlas plus text is 2 draw calls.
Glyphs come from one atlas texture, so text batches with other text. Interleaving textures
breaks batches — draw from atlases (`SpriteSheet`, `image_region`) when you can.

## 4. 3D drawing

```firefly
Mesh cube = Mesh.cube()                                      // also sphere(detail), plane(subdiv), cylinder(detail)
Material red = new Material(Color::hex(0xD03030)).roughness(0.4)   // color, texture, metallic, roughness, emissive, alpha, unlit, double_sided, cast_shadows, wireframe, uv_scale, shader
Camera3D cam = new Camera3D(Vec3(6.0, 5.0, 8.0)).look_at(Vec3::zero())   // fov (degrees), near, far, ortho_height (> 0: orthographic)

void draw(Renderer r) {
    r.begin3d(cam)
    r.sky(Color::hex(0x3070C0), Color::hex(0xC0D8F0), Color::hex(0x404850))   // gradient top / horizon / bottom
    r.ambient(Color::white(), 0.25)
    r.directional_light(Vec3(0.7, -1.0, 0.1), Color::white(), 1.2, true)   // direction it travels; true = shadows
    r.point_light(Vec3(1.0, 2.0, 0.0), Color::hex(0xFF8020), 8.0, 6.0)     // position, colour, intensity, range
    r.mesh(cube, red, Transform::at(Vec3(0.0, 0.5, 0.0)).rotated_y(0.6))
    r.mesh_at(cube, red, Vec3(2.0, 0.5, 0.0), 0.5)          // position + uniform scale
    r.instances(cube, red, matrices)                         // Mat4[]: one draw call
    r.node(scene_root)                                       // scene graph
    r.line3d(Vec3::zero(), Vec3::one(), Color::red()); r.grid(10, 1.0, Color::hex(0x808080)); r.axes(1.0)
    r.screen()                                               // then 2D: HUD over the 3D image
    r.text("score", Vec2(10.0, 10.0), 20.0, Color::white())
}
```

* **Coordinates**: right-handed, +Y up, the camera looks down -Z; meshes' front faces are
  counter-clockwise. `Transform` is a value struct `{Vec3 position, Quat rotation, Vec3 scale}`
  with builder methods returning a changed copy: `Transform::at(p)`, `Transform::identity()`,
  `moved`, `with_position`, `with_rotation(Quat::from_euler(yaw, pitch, roll))`, `scaled(s)`,
  `scaled3(v)`, `rotated(axis, angle)`, `rotated_x/y/z`, `matrix()` → `Mat4`.
* **Meshes**: built-in primitives are unit-sized and centred; `Mesh.from_points(Vec3[],
  Vec2[] uvs, int[] indices)` (normals computed) or `Mesh.create(float[] vertices, int[] indices,
  compute_normals)` with 8 floats per vertex (`x y z nx ny nz u v`).
* **Lighting**: PBR-lite (GGX specular + Lambert diffuse, metallic/roughness), up to 4
  directional and 16 point lights per frame, hemisphere ambient, one shadow-casting directional
  light (2048² PCF shadow map covering `shadow_area(half_size)` units around the first camera's
  target, texel-snapped so it does not shimmer). Colours and textures are sRGB; lighting is
  computed in linear space. No tone mapping: keep total light intensity around 1–2.
* **Sorting**: opaque meshes are grouped by shader / material / mesh, and adjacent draws of the
  same mesh+material are merged into one instanced draw. Transparent meshes (`alpha < 1`, or
  drawn with `Blend.ADD`/`MULTIPLY`) are drawn after, back to front, without depth writes.
* **Scene graph**: `SceneNode(mesh, material)` (or `SceneNode()` for a group) with `position`
  (Vec3), `rotation` (Quat), `scale` (Vec3), `rotate(axis, angle)`, `transform()` /
  `set_transform(t)`, `tint`, `visible`, `children`, `add(child)`, `local()` / `world(parent)`
  (Mat4); `r.node(root)` draws the tree.
* **Camera helpers**: `OrbitCamera` (drag/arrows to rotate, wheel to zoom; `center`,
  `yaw pitch distance`) and `FlyCamera` (WASD + Space/Shift, mouse look — call `mouse.lock()`).
  Call `helper.update(keys, mouse, dt)` in `update` and draw with `helper.camera`.
* `r.project(Vec3)` → `Vec2` screen position, `r.project_depth(Vec3)` (labels over 3D objects).
* **MSAA** 4x on the screen (render targets are not multisampled).
* **Custom shaders**: `new Shader(wgsl)` / `Shader.load("x.wgsl")` provides
  `fn shade(s: Surface) -> vec4<f32>` appended to the built-in mesh shader; `Surface` has
  `world`, `normal`, `uv`, `albedo` (material × texture × tint, linear), `view_dir`, `time`;
  call `lit(s)` for the built-in lighting. Errors are reported when the shader is created.
  The scene/material uniforms (`scene.*`, `mat.*`, see `rt/src/gfx/shaders/mesh.wgsl`) are
  visible too. (In a Firefly string literal write braces as `\{` `\}`.)

2D and 3D mix freely in one frame: commands are ordered by layer, then by call order; each run of
3D commands is drawn with depth testing, 2D quads draw over what is already there.

## 5. Headless runs and test scripts

* `FIREFLY_GFX_SNAPSHOT=out.png` renders offscreen on the GPU (no window): the script (if any)
  plus 3 frames (or `FIREFLY_GFX_FRAMES`), then saves the last frame. `FIREFLY_GFX_SCALE=2`
  simulates a HiDPI screen.
* `FIREFLY_GFX_SCRIPT="..."` or `gfx_script("...")` before `run_game` replaces the player with a
  script; time advances exactly 1/60 s per frame, so state is deterministic. Without a snapshot
  no GPU is used at all (the "null renderer" records and counts commands), so scripted tests run
  anywhere, also without Vulkan. `FIREFLY_GFX_HEADLESS=1` runs headless without a script (60
  frames); add `FIREFLY_GFX_GPU=1` to render on the GPU anyway (benchmarks).
* Script steps, separated by `;`:

| step | meaning |
|---|---|
| `frames:N` / `wait:N` | run N frames |
| `key:Space` / `key:A,B,C` | press, one frame, release (each key) |
| `down:Left` / `up:Left` | change a key and keep it |
| `hold:Right=30` | hold a key for 30 frames |
| `mouse:100,200` / `move:100,200` | move the pointer (window coordinates; mapped like real input) |
| `click` / `click:right` / `click:100,200` / `click:100,200,right` | press + one frame + release |
| `mousedown[:b]` / `mouseup[:b]` | |
| `wheel:2` | wheel steps |
| `type:hello` | typed text |
| `pad:A` / `padhold:A=10` / `paddown:A` / `padup:A` / `axis:LeftX=0.5` | a virtual gamepad 0 |
| `resize:800,600` | resize the (virtual) window |
| `quit` | end the game |

  After the last step one more frame runs (`FIREFLY_GFX_FRAMES` to change), then `run_game`
  returns. Tests: `tests/programs/gfx_*.ffx` print state after scripts;
  `tests/gfx.rs` renders `tests/gfx/*.ffx` and compares with reference PNGs
  (`image_diff(a, b, tolerance)` → fraction of differing pixels; `FIREFLY_GFX_BLESS=1` rewrites
  the references).

## 6. Platforms and builds

* Linux: Vulkan (`libvulkan.so.1`, dlopened) via any driver — including Mesa's llvmpipe
  software rasteriser (everything here was tested on it); X11 and Wayland windows (dlopened).
  `WGPU_BACKEND=gl` etc. are honoured.
* Windows: DX12 or Vulkan; macOS: Metal. The code compiles for both, but **macOS game windows
  are not supported yet**: AppKit only allows windows on the main thread and Firefly programs
  run on a worker thread; `run_game` reports this as a runtime error (snapshots work). The fix
  is to run the event loop on the main thread and the program on the worker, shared with the GUI.
* `firefly run` (JIT) and `firefly build` (C and Cranelift backends) both work; the gfx runtime
  is part of the runtime library and dropped by `--gc-sections` when unused.
* WebAssembly and cross targets: `firefly build --target wasm|<os-arch>` rejects programs using
  the engine with "the game engine ... is not available on the wasm target yet".

## 7. Runtime boundary (for engine and tool authors)

The Firefly library is a thin layer over `__gfx_*` builtins (table in
`src/check/builtins.rs`, implementation in `rt/src/gfx/mod.rs`). All values are `i64`/`f64`
at the C ABI; resources are integer **handles** — the runtime never stores pointers to Firefly
objects, so the GC is unaffected. Arrays (`float[]`, `int[]`) are read during the call only.

| group | builtins |
|---|---|
| loop | `open(title, w, h, flags, msaa)` (flags: 1 vsync, 2 fullscreen, 4 resizable, 8 pixel art), `virtual(w, h)`, `script(s)`, `poll() -> bool` (start a frame: input/script; false = end), `dt()`, `end_update()` (clear per-update input edges), `present()` (render the recorded frame), `shutdown()`, `quit()`, `time()`, `fps()`, `frame()`, `size(i)` (0 game w, 1 game h, 2 dpi, 3/4 window w/h), `set_title`, `set_fullscreen`, `set_vsync`, `stat(name)`, `gpu_name()`, `image_diff(a, b, tol)` |
| input | `key(name, mode)` (0 down, 1 pressed, 2 released), `text()`, `mouse(i)` (0 x, 1 y, 2 dx, 3 dy, 4 wheel, 5 wheel x), `button(b, mode)`, `cursor(mode)` (0 normal, 1 hidden, 2 locked), `pad_count()`, `pad_button(pad, name, mode)`, `pad_axis(pad, name)`, `pad_name(pad)` |
| resources | `texture_load(path)`, `texture_pixels(w, h, int[])`, `texture_size(t, i)`, `texture_filter(t, smooth)`, `target_create(w, h)`, `font_load(path)`, `text_size(font, s, size, i)`, `mesh_primitive(kind, detail)`, `mesh_create(float[], int[], normals)`, `mesh_info(m, i)`, `material_create()`, `material_set(m, prop, f)`, `material_color(m, prop, c)`, `material_texture(m, t)`, `material_shader(m, s)`, `shader_create(wgsl)` |
| 2D | `clear(c)`, `layer(z)`, `blend(mode)`, `camera2d(x, y, zoom, rot)`, `camera_reset()`, `begin_target(t)`, `end_target()`, `sprite(t, sx, sy, sw, sh, x, y, w, h, rot, ox, oy, tint, flags)` (w < 0 = region size; flags 1 flip x, 2 flip y), `rect(x, y, w, h, rot, ox, oy, c)`, `circle(x, y, r, c, thickness)`, `line(...)`, `poly(xs, ys, c)`, `text_draw(font, s, x, y, size, c)` |
| 3D | `camera3d(eye, target, up, fov, near, far, ortho)`, `sky(top, horizon, bottom)`, `ambient(c, k)`, `dir_light(dx, dy, dz, c, k, shadows)`, `point_light(x, y, z, c, k, range)`, `shadow_area(e)`, `draw_trs(mesh, mat, p, q, s, tint)`, `draw_matrix(mesh, mat, m[16], tint)`, `draw_instances(mesh, mat, m[16n], tint)`, `line3d(a, b, c)`, `trs_matrix(out[16], parent[16 or 0], p, q, s)`, `project(x, y, z, i)` |

Runtime structure (`rt/src/gfx/`): `mod.rs` state, builtins, loop timing and script driver ·
`frame.rs` the recorded frame (commands + instance arrays; adjacent compatible commands merge
as they are recorded) · `gpu.rs` wgpu device, resource upload, pipeline cache, command
sorting/batching, shadow/target/main/blit passes, snapshot read-back · `window.rs` winit window
(event loop shared with the GUI via `gui::desktop::take_event_loop`) · `input.rs` key tables and
the script parser · `gamepad.rs` evdev · `font.rs` fontdue glyph atlas · `mesh.rs` primitives ·
`math.rs` matrices/quaternions · `shaders/*.wgsl`.

**Extending it** (game systems built on top):

* *Audio, physics, tilemaps* need no renderer changes: tilemaps are `image_region` calls from an
  atlas (one draw call per layer); physics updates `Transform`s in `update`.
* *glTF models*: parse in Firefly or Rust, create meshes with `mesh_create` (one per primitive)
  and materials with `material_*`, build a `SceneNode` tree. Skinning would need a new vertex layout
  (joints/weights) + a joint-matrix uniform: add a `PK::Skinned` pipeline in `gpu.rs`.
* *Browser export*: wgpu targets WebGPU/WebGL2 from wasm32. The frame recording (`frame.rs`) and
  `gpu.rs` are platform independent; what is missing is the wasm build of the runtime (the
  wasm target currently uses the C runtime, `rt-c/`) — either compile `rt/src/gfx` for wasm32
  with `wgpu` + `web-sys`, or implement the `__gfx_*` list in JS (like `web/ui.js` does for the
  GUI) with WebGL2: the list above is the whole contract, and the null renderer's semantics
  (record, sort by layer, batch) are what a JS backend reproduces.
* *Component UI on the engine*: draw it with the 2D API in screen space on a high layer; text
  measurement is `Font.width/height`; input is `keys.text()`, `mouse`.
* *Value types*: the Firefly API uses `Vec2/Vec3/Quat/Mat4/Color` from `std/math3d.ffx`; the
  builtins stay scalar (`f64`/`i64`), so `gfx.ffx` unpacks fields at the call. Colours cross as
  packed ints (`0xRRGGBB`, top byte = 255 − alpha; `__gfx_c(Color)`), matrices as `float[16]`
  column-major (`Mat4.to_array()`).

## 8. Performance (llvmpipe software Vulkan, 2 cores shared with other builds, load ~9)

Measured with `bench/gfx_sprites.ffx` (16x16 rotated, tinted, moving sprites, 960x540, no
MSAA) and `examples/game3d.ffx`; numbers on a real GPU will be far higher — llvmpipe rasterises
on the CPU, and the machine was heavily shared, so treat these as lower bounds.

| scene | CPU only (null renderer) | rendered on llvmpipe | draw calls |
|---|---|---|---|
| 1 000 sprites + text | — | 70 fps (14 ms) | 2 |
| 2 000 sprites | — | 28 fps (36 ms) | 2 |
| 10 000 sprites | — | 6–11 fps | 2 |
| 30 000 sprites | 2 ms/frame (490 fps) | 2.2–2.4 fps | 2 |
| game3d (420 mesh instances, shadows, 4x MSAA, 1024x600, HUD) | 1.4 ms/frame | 3–9 fps | 20 |

Batching works as intended — tens of thousands of sprites cost 2 draw calls and ~2 ms of CPU
time; on llvmpipe the cost is fill rate (blending into an sRGB target), which a hardware GPU
does orders of magnitude faster. 60 fps on llvmpipe holds up to roughly 1 000 sprites.

## 9. Not included yet

Skeletal animation, glTF loading, audio, physics, a particle system (draw sprites with
`Blend.ADD`), cube-map skyboxes (gradient sky only), point-light shadows, cascaded shadow maps,
post-processing chains beyond render targets, mipmaps, IME composition, touch input, gamepads
on Windows/macOS, rumble, multiple windows, macOS windows (see above), the browser backend.
