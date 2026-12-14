{
  description = "sandboxWM — Wayland compositor with tiling and a 2D physics sandbox";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      supportedSystems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
    in
    {
      packages = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "sandboxWM";
            version = "0.2.0";
            src = ./.;
            cargoLock.lockFile = ./Cargo.lock;

            nativeBuildInputs = [ pkgs.pkg-config ];
            buildInputs = with pkgs; [
              wayland
              libxkbcommon
              libinput
              udev
              seatd
              mesa
              libgbm
              libdrm
              pixman
              libGL
              libx11
              libxcursor
              libxi
            ];

            postInstall = ''
              install -Dm755 contrib/sandboxwm-session $out/bin/sandboxwm-session
              install -Dm644 contrib/sandboxwm.desktop $out/share/wayland-sessions/sandboxwm.desktop
              install -Dm644 contrib/sandboxwm-portals.conf $out/share/xdg-desktop-portal/sandboxwm-portals.conf
              if [ -f config/config.toml ]; then
                install -Dm644 config/config.toml $out/share/sandboxWM/config.toml
              fi
            '';

            passthru.providedSessions = [ "sandboxwm" ];

            meta = with pkgs.lib; {
              description = "Wayland compositor combining BSP tiling and a 2D physics sandbox";
              license = licenses.gpl3Plus;
              platforms = platforms.linux;
              mainProgram = "sandboxWM";
            };
          };
        });

      devShells = forAllSystems (system: {
        default = import ./shell.nix { pkgs = nixpkgs.legacyPackages.${system}; };
      });

      nixosModules.default = { config, lib, pkgs, ... }:
        let
          cfg = config.programs.sandboxwm;
        in
        {
          options.programs.sandboxwm = {
            enable = lib.mkEnableOption "sandboxWM Wayland compositor";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
              description = "The sandboxWM package to install.";
            };
            xwayland.enable = lib.mkOption {
              type = lib.types.bool;
              default = true;
              description = "Enable XWayland support for X11 applications.";
            };
          };

          config = lib.mkIf cfg.enable {
            environment.systemPackages = [ cfg.package ]
              ++ lib.optional cfg.xwayland.enable pkgs.xwayland;
            services.displayManager.sessionPackages = [ cfg.package ];
            security.polkit.enable = lib.mkDefault true;
            xdg.portal = {
              enable = lib.mkDefault true;
              wlr.enable = lib.mkDefault true;
              extraPortals = lib.mkDefault [ pkgs.xdg-desktop-portal-gtk ];
              config.sandboxwm = lib.mkDefault {
                default = [ "wlr" "gtk" ];
                "org.freedesktop.impl.portal.ScreenCast" = [ "wlr" ];
                "org.freedesktop.impl.portal.Screenshot" = [ "wlr" ];
              };
            };
          };
        };
    };
}
