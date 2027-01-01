{
  description = "voice-bridge development environment";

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
      mkVoiceBridge =
        pkgs:
        pkgs.rustPlatform.buildRustPackage {
          pname = "voice-bridge";
          inherit version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              (pkgs.lib.fileset.difference ./native (
                pkgs.lib.fileset.unions [
                  (pkgs.lib.fileset.maybeMissing ./native/target)
                  (pkgs.lib.fileset.maybeMissing ./native/stt-worker/target)
                  (pkgs.lib.fileset.maybeMissing ./native/voice-bridge-core/.viz)
                ]
              ))
              ./plugins
            ];
          };
          cargoRoot = "native";
          buildAndTestSubdir = "native";
          cargoLock.lockFile = ./native/Cargo.lock;
          cargoBuildFlags = [ "--workspace" ];
          nativeBuildInputs = [
            pkgs.cmake
            pkgs.ninja
            pkgs.pkg-config
          ];
          # Keep these tools on PATH for the STT worker's build script, but stop
          # Nix's ninja setup hook from replacing the Rust build/install/check phases.
          dontUseNinjaBuild = true;
          dontUseNinjaInstall = true;
          dontUseNinjaCheck = true;
          doCheck = false;
          installPhase = ''
            runHook preInstall
            install -Dm755 target/release/voice-bridge $out/bin/voice-bridge
            install -Dm755 target/release/voice-bridge-stt-worker $out/bin/voice-bridge-stt-worker
            runHook postInstall
          '';
        };
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          voice-bridge = mkVoiceBridge pkgs;
          voice-bridge-stt-worker = pkgs.runCommand "voice-bridge-stt-worker-${version}" { } ''
            mkdir -p $out/bin
            ln -s ${voice-bridge}/bin/voice-bridge-stt-worker $out/bin/voice-bridge-stt-worker
          '';
        in
        {
          inherit voice-bridge voice-bridge-stt-worker;
          default = voice-bridge;
        }
      );

      homeModules = {
        default = import ./nix/home-module.nix { inherit self; };
        voice-bridge = import ./nix/home-module.nix { inherit self; };
      };

      devShells = forAllSystems (
        pkgs:
        let
          # Wayland client headers for the SCTK layer-shell overlay (Task 12).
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
          ];
          # Build inputs for the Rust workspace, including stt-worker's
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
        in
        {
          default = pkgs.mkShell (
            {
              packages = [
                pkgs.git
                pkgs.helix # macro fixture tests drive a real helix in a PTY
              ]
              ++ linuxTools
              ++ nativeTools;
              buildInputs = waylandLibs;

              LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";

              shellHook = ''
                echo "voice-bridge dev shell"
                echo "  helix  $(helix --version 2>&1 | head -n 1)"
                echo "  rust   $(rustc --version 2>&1) | cargo $(cargo --version 2>&1)"
                if command -v wtype >/dev/null 2>&1; then
                  echo "  wtype  $(command -v wtype)"
                fi
                echo "  build  cargo build --release -p voice-bridge --manifest-path native/Cargo.toml"
              '';
            }
            // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
              LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath waylandLibs;
            }
          );
        }
      );
    };
}
