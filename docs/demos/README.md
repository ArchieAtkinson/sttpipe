# README demo GIFs

These GIFs are rendered from scripted scenarios, not recorded from a desktop. Each frame composites the real overlay drawing code from `sttpipe-overlay` with a simulated editor pane, typed text and a keybind strip. The strip uses the standard keybinds and highlights the chord used at each step. The speaking light is green during scripted speech and grey during pauses, so pauses are visible in each loop. The GIFs show how the UI looks and moves; they are not evidence that the daemon or Helix ran.

Each GIF is generated from a JSON timeline in `native/sttpipe-demo/scenarios/`. Regenerate them from the repository root with:

```sh
just demos
```

`leader.gif` is the exception: it has no timeline, and is rendered directly by `sttpipe-demo --leader`, which draws the real overlay pill with `render_overlay` and the palette growing out of it with `render_leader` at the same 220 ms cadence the leader itself runs.

This requires `ffmpeg`. Frames are rendered deterministically at fixed times, so repeated runs produce the same images.
