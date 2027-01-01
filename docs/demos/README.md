# README demo GIFs

These GIFs are scripted illustrations, not screen recordings. Each frame composites the real overlay drawing code from `sttpipe-overlay` with a simulated editor pane and typed text. They show how the UI looks and moves; they are not evidence that the daemon or Helix ran.

Each GIF is generated from a JSON timeline in `native/sttpipe-demo/scenarios/`. Regenerate both from the repository root with:

```sh
just demos
```

This requires `ffmpeg`. Frames are rendered deterministically at fixed times, so repeated runs produce the same images.
