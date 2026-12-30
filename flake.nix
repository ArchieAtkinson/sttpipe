{
  description = "voice-bridge development environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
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
          # Build and runtime inputs for the optional GTK4 layer-shell overlay.
          overlayRuntime = pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.gtk4
            pkgs.gtk4-layer-shell
            pkgs.gobject-introspection
            pkgs.cairo
            pkgs.glib
            pkgs.pango
            pkgs.gdk-pixbuf
            pkgs.graphene
            pkgs.harfbuzz
            pkgs.at-spi2-core
          ];
          # Wayland and audio tooling is Linux-only; keep the shell evaluable on darwin.
          linuxTools = pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.wtype # key injection for Helix macros
            pkgs.pipewire # pw-play, pw-cat, pw-record
          ]
          ++ overlayRuntime;
          # Build inputs for native/stt-worker, which links transcribe.cpp.
          nativeTools = [
            pkgs.rustc
            pkgs.cargo
            pkgs.cmake
            pkgs.ninja
            pkgs.pkg-config
            pkgs.clang # libclang for bindgen
            pkgs.libclang.lib
          ]
          ++ pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.vulkan-headers
            pkgs.vulkan-loader
            pkgs.spirv-headers # SPIRV-HeadersConfig.cmake for ggml-vulkan
            pkgs.shaderc # glslc for ggml's Vulkan shaders
            pkgs.glslang # glslangValidator checked by FindVulkan
          ];
          # Handy only exists in newer nixpkgs; the pinned 25.05 does not have it.
          handy = pkgs.lib.optional (pkgs.stdenv.isLinux && pkgs ? handy) pkgs.handy;
        in
        {
          default = pkgs.mkShell (
            {
              packages = [
                pkgs.uv
                pkgs.python314
                pkgs.git
                pkgs.helix # macro fixture tests drive a real helix in a PTY
              ]
              ++ linuxTools
              ++ nativeTools
              ++ handy;

              LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";

              shellHook = ''
                echo "voice-bridge dev shell"
                echo "  python $(python --version 2>&1) | uv $(uv --version 2>&1)"
                echo "  helix  $(helix --version 2>&1 | head -n 1)"
                echo "  rust   $(rustc --version 2>&1) | cargo $(cargo --version 2>&1)"
                if command -v wtype >/dev/null 2>&1; then
                  echo "  wtype  $(command -v wtype)"
                fi
                echo "  overlay: run 'uv sync --extra overlay' to install the GTK4 bindings"
              '';
            }
            // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
              # PyGObject loads these at runtime, outside buildInputs' setup hooks.
              GI_TYPELIB_PATH = pkgs.lib.makeSearchPath "lib/girepository-1.0" overlayRuntime;
              LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath overlayRuntime;
            }
          );
        }
      );
    };
}
