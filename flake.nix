{
  description = "sttpipe (Speech To Text Pipeline) development environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
  };

  outputs =
    { self, nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      version = (builtins.fromTOML (builtins.readFile ./native/Cargo.toml)).workspace.package.version;
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      mkSttpipe =
        pkgs:
        pkgs.rustPlatform.buildRustPackage {
          pname = "sttpipe";
          inherit version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              (pkgs.lib.fileset.difference ./native (
                pkgs.lib.fileset.unions [
                  (pkgs.lib.fileset.maybeMissing ./native/target)
                  (pkgs.lib.fileset.maybeMissing ./native/sttpipe-worker/target)
                  (pkgs.lib.fileset.maybeMissing ./native/sttpipe-core/.viz)
                ]
              ))
              ./plugins
            ];
          };
          cargoRoot = "native";
          buildAndTestSubdir = "native";
          cargoLock.lockFile = ./native/Cargo.lock;
          # sttpipe-demo is a development-only GIF generator; keep it out of the package.
          cargoBuildFlags = [ "-p" "sttpipe" "-p" "sttpipe-worker" ];
          nativeBuildInputs = [
            pkgs.cmake
            pkgs.ninja
            pkgs.pkg-config
            pkgs.makeWrapper
          ];
          # `sttpipe leader` dlopens libxkbcommon at runtime; put it on the
          # wrapper's LD_LIBRARY_PATH rather than linking it at build time.
          postInstall = ''
            wrapProgram $out/bin/sttpipe --prefix LD_LIBRARY_PATH : ${pkgs.libxkbcommon}/lib
          '';
          # Keep these tools on PATH for the STT worker's build script, but stop
          # Nix's ninja setup hook from replacing the Rust build/install/check phases.
          dontUseNinjaBuild = true;
          dontUseNinjaInstall = true;
          dontUseNinjaCheck = true;
          doCheck = false;
        };
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          sttpipe = mkSttpipe pkgs;
          sttpipe-worker = pkgs.runCommand "sttpipe-worker-${version}" { } ''
            mkdir -p $out/bin
            ln -s ${sttpipe}/bin/sttpipe-worker $out/bin/sttpipe-worker
          '';
        in
        {
          inherit sttpipe sttpipe-worker;
          default = sttpipe;
        }
      );

      homeModules = {
        default = import ./nix/home-module.nix { inherit self; };
        sttpipe = import ./nix/home-module.nix { inherit self; };
      };

      devShells = forAllSystems (
        pkgs:
        let
          # Wayland client headers for the SCTK layer-shell overlay.
          # Linux-only; keep the shell evaluable on darwin.
          waylandLibs = pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.wayland
            pkgs.wayland-protocols
            pkgs.libxkbcommon
          ];
          # Runtime tools; Linux-only.
          linuxTools = pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.wtype # key injection for Helix via helix.lua
            pkgs.pipewire # pw-play, pw-cat, pw-record
            pkgs.dbus # dbus-run-session for headless compositor sessions
          ];
          # Headless Wayland and GUI/animation testing. sway (wlroots) supports
          # the wlr-layer-shell and relative-pointer protocols the overlay needs
          # and runs without a GPU via WLR_BACKENDS=headless WLR_RENDERER=pixman.
          guiTestTools = pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.sway
            pkgs.weston
            pkgs.wayland-utils # wayland-info
            pkgs.wlr-randr # headless output layout/scale
            pkgs.grim # screenshots from a wlroots compositor
            pkgs.wf-recorder # record overlay animations
            pkgs.imagemagick # compare/inspect rendered frames
            pkgs.ffmpeg # extract/animate frames from recordings
          ];
          # Python integration tests (pytest + pexpect) and image helpers.
          pythonTools = [
            pkgs.python3
            pkgs.uv
            pkgs.python3Packages.pytest
            pkgs.python3Packages.pexpect
            pkgs.python3Packages.pillow
          ];
          # Developer tooling for the Rust workspace.
          rustDevTools = [
            pkgs.clippy
            pkgs.rustfmt
            pkgs.rust-analyzer
            pkgs.cargo-nextest
          ];
          # Build inputs for the Rust workspace, including sttpipe-worker's
          # transcribe.cpp and Vulkan features.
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
          # Fully static musl builds (CPU-only worker): zig supplies the musl
          # C/C++ toolchain and RUST_LIB_SRC supplies the std sources for -Z build-std.
          staticTools = pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.zig
            pkgs.file # verify the release binaries are statically linked
          ];
        in
        {
          default = pkgs.mkShell (
            {
              packages = [
                pkgs.git
                pkgs.just
                pkgs.jq
                pkgs.shellcheck
                pkgs.helix # macro fixture tests drive a real helix in a PTY
              ]
              ++ linuxTools
              ++ guiTestTools
              ++ pythonTools
              ++ rustDevTools
              ++ nativeTools
              ++ staticTools;
              buildInputs = waylandLibs;

              LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";

              shellHook = ''
                echo "sttpipe dev shell"
                echo "  helix  $(helix --version 2>&1 | head -n 1)"
                echo "  rust   $(rustc --version 2>&1) | cargo $(cargo --version 2>&1)"
                if command -v wtype >/dev/null 2>&1; then
                  echo "  wtype  $(command -v wtype)"
                fi
                echo "  build  cargo build --release -p sttpipe --manifest-path native/Cargo.toml"
                if command -v sway >/dev/null 2>&1; then
                  echo "  gui    WLR_BACKENDS=headless WLR_RENDERER=pixman sway"
                fi
              '';
            }
            // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
              LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath waylandLibs;
              RUST_LIB_SRC = "${pkgs.rustPlatform.rustLibSrc}";
            }
          );
        }
      );
    };
}
