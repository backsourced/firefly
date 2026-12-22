# Making games with Firefly

Firefly's game support has three layers:

* the **GPU engine** (`run_game`, `Game`, `Renderer`, meshes, cameras, input), described in
  [gfx.md](gfx.md);
* the **game kit** on top of it, in this document: sound, assets, 3D models with skeletal
  animation, tweens, timers, animated sprites, particles, scenes, tilemaps and 2D/3D physics;
* the **browser export**, which runs the same program in a web page with WebGL2 and WebAudio.

Everything here except audio output and file loading is written in Firefly itself
(`src/std/game.ffx`, `physics2d.ffx`, `physics3d.ffx`, `model.ffx`, `audio.ffx`,
`assets.ffx`). That means it behaves the same on every platform and in the browser, and a
physics simulation gives the same numbers everywhere.

## A complete small game

```firefly
class Play extends Scene {
    World2D world = new World2D()
    Body2D ball = world.add_circle(Vec2(400.0, 100.0), 16.0, Body2D.DYNAMIC)
    Sound bounce = assets.sound("bounce.wav")
    ParticleEmitter sparks = new ParticleEmitter(200)

    void enter() {
        world.add_box(Vec2(400.0, 580.0), Vec2(800.0, 40.0), Body2D.STATIC)
        ball.restitution = 0.7
        world.on_begin(c -> { bounce.play_at(ball.position); sparks.burst(20, ball.position) })
    }
    void update(float dt) {
        if keys.pressed("Space") { ball.apply_central_impulse(Vec2(0.0, -400.0)) }
        world.step(dt)
        sparks.update(dt)
    }
    void draw(Renderer r) {
        r.circle(ball.position, 16.0, Color::hex(0xFFCC00))
        sparks.draw(r)
    }
}

run_game(new SceneGame("Ball", new Play()))         // a Game that runs a SceneManager
```

To get it to players:

* `firefly run ball.ffx` to play it now;
* `firefly build ball.ffx` for a native executable;
* `firefly build --target wasm ball.ffx -o web/ball` for a web page (`ball.html`, `.js`, `.wasm`,
  plus its assets).

## Sound (`Sound`, `Music`, `Audio`)

* `Sound.load("jump.wav")` loads a whole sound into memory. WAV (8/16/24/32-bit PCM and float),
  OGG Vorbis and MP3 are supported.
* `s.play()`, `s.play(volume, pitch, pan)` and `s.loop()` each return a `Voice`.
  * A `Voice` has `stop`, `pause`, `resume`, `set_volume`, `set_pitch` and `set_pan`.
* `s.play_at(Vec2)` and `s.play_at3d(Vec3)` play positional sound: volume falls off with
  distance from the listener and the sound is panned left/right.
  * Set the listener with `Audio.listener2d(pos)` or `Audio.set_listener(pos, forward)`.
* `Music.load("theme.ogg")` streams long tracks.
  * Methods: `play(looping)`, `stop`, `pause`, `resume`, `set_volume`, `playing()`.
* The mixer has buses: `Audio.volume(Bus.MASTER | Bus.MUSIC | Bus.SFX, v)`.

Where the sound goes:

* **Linux:** PulseAudio or ALSA, loaded at run time, so executables need no audio library to
  start.
* **Windows and macOS:** WASAPI and CoreAudio (through `cpal`).
* **Browser:** WebAudio.
* **No sound device:** the game runs silently.
* **Tests:** `FIREFLY_AUDIO_OUT=mix.wav` records the exact mix of a scripted run instead of
  playing it.

## Assets

* `assets.texture/sound/music/font/model/text/json(path)` loads a file once and caches it.
* Paths are relative to the program's folder.
* `assets.watch(true)` reloads changed textures while you develop.

Files in an `assets/` folder next to the entry file are packed automatically:

* into `.ffb` bundles and `bundle --exe` executables;
* next to the page by `--target wasm`, where the browser loads them before `start()` runs.

String literals in the entry file that name an existing asset file are packed as well.

## 3D models and skeletal animation (`Model`)

```firefly
Model hero = assets.model("robot.glb")      // glTF 2.0 (.glb / .gltf) or OBJ (+ .mtl)
hero.play("Walk", true, 0.3)                // loop, cross-fade 0.3 s from the current clip
hero.update(dt)                             // in update(): advances animation and skins
r.model(hero, Transform::at(Vec3(0.0, 0.0, 0.0)))   // in draw()
```

* glTF support covers:
  * meshes, the node hierarchy and materials (base colour, metallic/roughness, textures);
  * skins with GPU skinning (up to 4 joints per vertex);
  * animation clips with translation/rotation/scale and linear or step interpolation.
* Other methods:
  * `animations()` lists the clips;
  * `on_end(name -> ...)` runs when a clip finishes;
  * `node("Hand")` finds a node, and `node_point("Hand", offset)` gives its position in world space;
  * `instance()` shares one loaded model between many characters.

## 2D game kit (`game.ffx`)

* **Tweens:** `tween(0.0, 1.0, 0.5, Ease.OUT_QUAD, v -> { alpha = v })`.
  * Variants: `tween_vec2`, `tween_vec3`, `tween_color`.
  * Chain with `.delay()`, `.repeat(n)`, `.forever()`, `.yoyo()`, `.then(t)` and `.on_done(f)`.
  * There are about 20 easing curves (`Ease.IN_OUT_CUBIC`, `OUT_BACK`, `OUT_BOUNCE`, ...).
* **Timers:** `after(2.0, () -> spawn())` and `every(0.5, () -> tick())`, in game time, so they
  stop when the game is paused.
* `run_game` updates tweens and timers automatically before each `update`.
* **Animated sprites:**
  * Create one with `new AnimatedSprite(new SpriteSheet(tex, 16, 16))`.
  * Define clips with `add("run", [4, 5, 6, 7], 12.0, true)` or `add_range(...)`.
  * Then `play("run")`, `on_frame("run", 2, () -> step_sound.play())`, `on_end(...)`.
* **Particles:**
  * `ParticleEmitter` sets rate, lifetime, speed and angle spread, gravity, drag, start/end
    colour and size, and blend mode.
  * Methods: `burst(n, at)`, continuous emission, `update` and `draw(r)`.
  * `draw_billboards(...)` draws the particles in a 3D scene.
* **Scenes:**
  * Subclass `Scene` and override `enter`, `exit`, `pause`, `resume`, `update` and `draw`.
  * `SceneManager` provides `push`, `pop`, `push_fade`, and `switch_to(scene, fade_secs)` (fades
    between scenes); inside a scene, `scenes()` returns its manager.
  * `SceneGame(title, first_scene)` is a ready-made `Game` that runs a `SceneManager`.
* **Tilemaps:**
  * Load Tiled maps (`.tmj`, JSON) with `Tilemap.load("level1.tmj")`, or build them in code.
  * Tile layers and object layers are supported; read objects with `objects_of("coin")` and
    `prop(...)`.
  * Tile flags `Tile.SOLID` / `Tile.ONE_WAY` drive collision.
  * Drawing culls tiles to the camera view.
* **Platformer movement:** `TileBody` is a kinematic box that moves against the tilemap's solid
  and one-way tiles. It reports `on_ground`, `hit_ceiling` and `hit_wall`.

## Physics

**`World2D`** (`physics2d.ffx`):

* Shapes: circles, boxes and convex polygons.
* Body types: static, dynamic and kinematic.
* Simulation: gravity, restitution, friction, damping, fixed rotation.
* Filtering: collision layers/masks, and sensors (they detect overlaps without pushing).
* Events: `on_begin(contact -> ...)` and `on_end((a, b) -> ...)`.
* Queries: `raycast(from, to)`, `query_point(p)` and `query_box(lo, hi)`, `is_touching(a, b)`.
* `draw_debug(r, colour)` draws the bodies.
* The solver is a sequential-impulse design with warm starting, suited to a few hundred bodies.

**`World3D`** (`physics3d.ffx`):

* Shapes: spheres, boxes (oriented) and capsules.
* Supports gravity, friction, restitution, contact events and sensors.
* Queries: `raycast(...)` and `grounded(body)` for character controllers.
* `body.transform()` returns a `Transform` ready to pass to `r.mesh`.

## In the browser

* `firefly build --target wasm game.ffx -o out/game` writes `game.html`, `game.js` and
  `game.wasm` and copies the assets.
* `web/gfx.js` implements the engine on **WebGL2**:
  * sprites, text, shapes, render targets and blend modes;
  * meshes, materials, directional shadows, point lights, instancing, skinning and MSAA;
  * keyboard, mouse, touch (as mouse) and the Gamepad API;
  * WebAudio for sound;
  * `requestAnimationFrame` drives the loop, with the same fixed timestep as on desktop.
* The page accepts `?script=...` with the same script language as `FIREFLY_GFX_SCRIPT`.
  `tests/web_game.sh` uses that to play every example in headless Chrome and screenshot it.

## Examples

* `examples/game2d.ffx` is a pixel-art arena game: sprites, collisions and score.
* `examples/game3d.ffx` is a garden scene: lit 3D, shadows, instancing, transparency, an
  orbit camera and a HUD.
* `examples/platformer/` is a complete small game:
  * a title screen, a pause scene and a win scene;
  * a Tiled map, the hero as a `TileBody`, physics crates you can push and stand on;
  * coins, particles, animated sprites, tweens, sound effects and music.
* `examples/character3d.ffx` is an animated glTF character: three clips with cross-fades,
  physics crates and particles.

## Testing games

* `FIREFLY_GFX_SCRIPT="frames:20;key:Space;hold:Right=60"` plays a game from a script, with no
  GPU and exactly 1/60 s per frame. Golden tests can print positions and scores.
* `FIREFLY_GFX_SNAPSHOT=out.png` renders the last frame offscreen. `image_diff` compares two
  images within a tolerance.
* `FIREFLY_AUDIO_OUT=mix.wav` records the sound of a scripted run.
* `tests/web_game.sh` runs the examples in headless Chrome.

## Limitations

* No IME or touch gestures beyond mouse emulation.
* No morph targets, no glTF cameras or lights, and no KTX2 or Draco compression.
* Physics:
  * there are no joints, continuous collision detection or 3D convex meshes;
  * the 3D world suits dozens to hundreds of bodies, not thousands.
* Audio has no effects (reverb, filters) and no Doppler.
* On macOS a game window still cannot open from the Firefly thread; see gfx.md.
