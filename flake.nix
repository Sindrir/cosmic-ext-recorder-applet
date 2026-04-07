{
  description = "Recorder for COSMIC™ - an unofficial audio recorder applet for the COSMIC™ desktop";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};

      runtimeLibs = with pkgs; [
        wayland
        libxkbcommon
      ];
    in
    {
      devShells.${system}.default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [
          cargo
          rustc
          pkg-config
          just
          # Runtime tools used by the applet
          pipewire      # provides pw-record and pw-metadata
          wireplumber   # provides wpctl (desktop audio discovery)
          ffmpeg        # merges mic + desktop tracks
        ];

        buildInputs = with pkgs; [
          wayland
          libxkbcommon
        ];

        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
      };

      homeManagerModules.default = { pkgs, ... }:
        let
          pkg = self.packages.${system}.default;
        in
        {
          home.packages = [ pkg ];
          xdg.dataFile."dbus-1/services/dev.sindrir.CosmicExtRecorderApplet.service".source =
            "${pkg}/share/dbus-1/services/dev.sindrir.CosmicExtRecorderApplet.service";
          xdg.dataFile."applications/dev.sindrir.CosmicExtRecorderApplet.desktop".source =
            "${pkg}/share/applications/dev.sindrir.CosmicExtRecorderApplet.desktop";
          xdg.dataFile."applications/dev.sindrir.CosmicExtRecorderApplet.VuMeter.desktop".source =
            "${pkg}/share/applications/dev.sindrir.CosmicExtRecorderApplet.VuMeter.desktop";
        };

      packages.${system}.default = pkgs.rustPlatform.buildRustPackage {
        pname = "cosmic-ext-recorder-applet";
        version = "0.1.0";
        src = ./.;
        cargoLock = {
          lockFile = ./Cargo.lock;
          # libcosmic embeds iced as a git submodule. cargoLock.outputHashes fetches
          # via pkgs.fetchgit without fetchSubmodules, which would exclude iced.
          # allowBuiltinFetchGit = true uses builtins.fetchGit { submodules = true }
          # at evaluation time — this requires network, so pure eval is not possible.
          # Build with: nix build --impure
          allowBuiltinFetchGit = true;
          outputHashes = {
            "accesskit-0.16.0" = "sha256-uoLcd116WXQTu1ZTfJDEl9+3UPpGBN/QuJpkkGyRADQ=";
            "atomicwrites-0.4.2" = "sha256-QZSuGPrJXh+svMeFWqAXoqZQxLq/WfIiamqvjJNVhxA=";
            "clipboard_macos-0.1.0" = "sha256-+8CGmBf1Gl9gnBDtuKtkzUE5rySebhH7Bsq/kNlJofY=";
            "cosmic-client-toolkit-0.1.0" = "sha256-KvXQJ/EIRyrlmi80WKl2T9Bn+j7GCfQlcjgcEVUxPkc=";
            "cosmic-freedesktop-icons-0.4.0" = "sha256-D4bWHQ4Dp8UGiZjc6geh2c2SGYhB7mX13THpCUie1c4=";
            "cosmic-panel-config-0.1.0" = "sha256-ZNbX9Xs84TQmoke+xEolpkGqgJkC/lIuMKWRJjgZ+nE=";
            "cosmic-settings-daemon-0.1.0" = "sha256-QIupze3m2au51yJWsBylz2rBfeqreFX2D/F2+JbIWmg=";
            "cosmic-text-0.18.2" = "sha256-GtE77slx3MS9tYuG/S4HXUeJF8xurKcPiqLsh93Tt2o=";
            "dpi-0.1.1" = "sha256-yfGGUoKKZCqrUSNyrN8FpIl1SNKaElO5QOkSBW/YwF4=";
            "iced_glyphon-0.6.0" = "sha256-u1vnsOjP8npQ57NNSikotuHxpi4Mp/rV9038vAgCsfQ=";
            "smithay-clipboard-0.8.0" = "sha256-4InFXm0ahrqFrtNLeqIuE3yeOpxKZJZx+Bc0yQDtv34=";
            "softbuffer-0.4.1" = "sha256-/ocK79Lr5ywP/bb5mrcm7eTzeBbwpOazojvFUsAjMKM=";
          };
        };

        nativeBuildInputs = with pkgs; [
          pkg-config
          just
          makeWrapper
        ];

        buildInputs = with pkgs; [
          wayland
          libxkbcommon
        ];

        justFlags = "prefix=${placeholder "out"}";

        postFixup = ''
          wrapProgram $out/bin/cosmic-ext-recorder-applet \
            --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.pipewire pkgs.ffmpeg ]} \
            --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs}
          wrapProgram $out/bin/cosmic-ext-recorder-applet-daemon \
            --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.pipewire pkgs.wireplumber pkgs.ffmpeg ]} \
            --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs}
          wrapProgram $out/bin/cosmic-ext-recorder-applet-vu-meter \
            --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.pipewire ]} \
            --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibs}
        '';
      };
    };
}
