{
  description = "voice-bridge development environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.05";
  };

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      devShells = forAllSystems (
        pkgs:
        let
          # Wayland and audio tooling is Linux-only; keep the shell evaluable on darwin.
          linuxTools = pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.wtype # key injection for Helix macros
            pkgs.pipewire # pw-play, pw-cat, pw-record
            pkgs.pulseaudio # paplay, parec fallbacks (via pipewire-pulse)
            pkgs.alsa-utils # arecord, aplay fallbacks
            pkgs.libnotify # notify-send for mode/error cues
          ];
          # Handy only exists in newer nixpkgs; the pinned 25.05 does not have it.
          handy = pkgs.lib.optional (pkgs.stdenv.isLinux && pkgs ? handy) pkgs.handy;
          # sherpa-onnx wheels link libstdc++.so.6 / libgomp.so.1, which are not on
          # NixOS's default loader search path.
          ccLibDir = pkgs.lib.optionalString pkgs.stdenv.isLinux "${pkgs.stdenv.cc.cc.lib}/lib";
        in
        {
          default = pkgs.mkShell {
            packages = [
              pkgs.uv
              pkgs.python314
              pkgs.git
              pkgs.helix # macro fixture tests drive a real helix in a PTY
            ]
            ++ linuxTools
            ++ handy;

            shellHook = ''
              ${pkgs.lib.optionalString pkgs.stdenv.isLinux ''
                export LD_LIBRARY_PATH="${ccLibDir}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
              ''}
              echo "voice-bridge dev shell"
              echo "  python $(python --version 2>&1) | uv $(uv --version 2>&1)"
              echo "  helix  $(helix --version 2>&1 | head -n 1)"
              if command -v wtype >/dev/null 2>&1; then
                echo "  wtype  $(command -v wtype)"
              fi
              if ! command -v handy >/dev/null 2>&1; then
                echo "  note: 'handy' is not on PATH; Prose-mode integration needs the host's Handy." >&2
              fi
            '';
          };
        }
      );
    };
}
