{
  description = "Interactive MIDI keyboard to musical staff trainer";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      supportedSystems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
      pkgsFor = system: nixpkgs.legacyPackages.${system};

      # Single source of truth for the version: Cargo.toml.
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);

      # winit/eframe (and rfd for dbus, which opens the file picker) dlopen
      # these at runtime rather than linking them, so
      # they must be findable at run time (rpath for the package,
      # LD_LIBRARY_PATH for the dev shell), not just at build time.
      runtimeLibsFor =
        pkgs: with pkgs; [
          libGL
          libxkbcommon
          wayland
          libx11
          libxcursor
          libxrandr
          libxi
          dbus
          fontconfig
        ];
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          runtimeLibs = runtimeLibsFor pkgs;
        in
        {
          midi-staff-trainer = pkgs.rustPlatform.buildRustPackage {
            pname = cargoToml.package.name;
            inherit (cargoToml.package) version;
            src = ./.;
            cargoLock.lockFile = ./Cargo.lock;
            nativeBuildInputs = [ pkgs.pkg-config ];
            buildInputs = [ pkgs.alsa-lib ] ++ runtimeLibs;
            postFixup = ''
              patchelf --add-rpath ${pkgs.lib.makeLibraryPath runtimeLibs} \
                $out/bin/midi-staff-trainer
            '';
            meta = {
              description = cargoToml.package.description;
              license = pkgs.lib.licenses.bsd3;
              mainProgram = "midi-staff-trainer";
            };
          };
          default = self.packages.${system}.midi-staff-trainer;
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          runtimeLibs = runtimeLibsFor pkgs;
        in
        {
          default = pkgs.mkShell {
            nativeBuildInputs = with pkgs; [
              rustc
              cargo
              clippy
              rustfmt
              pkg-config
            ];
            buildInputs = [ pkgs.alsa-lib ] ++ runtimeLibs;
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
          };
        }
      );
    };
}
