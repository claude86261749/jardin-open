{
  description = "Jardin: a local chat UI for Google AI Studio and the Gemini app, and coding agents (agy, pi) in sandboxes, driven only by you";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  # agy (Antigravity CLI) for code sessions, pinned: the guard's rules were checked against this
  # exact build (crates/guard/policies/). Moving it means checking agy again and adding a policy.
  inputs.nixpkgs-agy.url = "github:NixOS/nixpkgs/c555305170f8bdcc9d420912c04cdf3d6d61d08c";
  # pi (pi-coding-agent) for code sessions: newer than nixpkgs above (pi bakes its model catalog in
  # at build time). `nix flake update nixpkgs-pi` moves it; then run the pi live test again.
  inputs.nixpkgs-pi.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs, nixpkgs-agy, nixpkgs-pi }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      linux = pkgs: pkgs.stdenv.hostPlatform.isLinux;

      # pasta drops CAP_SETFCAP before running the command in its user namespace; bubblewrap,
      # started there, needs it to create a user namespace of its own and map UID 0 (Linux >= 5.12).
      patchedPasst = pkgs: pkgs.passt.overrideAttrs (old: {
        patches = (old.patches or []) ++ [ ./patches/passt-keep-setfcap.patch ];
      });

      # ------------------------------------------------------------ the server
      jardin = pkgs: pkgs.rustPlatform.buildRustPackage {
        pname = "jardin";
        version = "0.1.0";
        src = pkgs.lib.fileset.toSource {
          root = ./.;
          fileset = pkgs.lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./crates ];
        };
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" "jardin-server" ];
        # nixpkgs' Rust builds link SQLite from nixpkgs (LIBSQLITE3_SYS_USE_PKG_CONFIG), not the
        # copy rusqlite bundles for other builds.
        nativeBuildInputs = [ pkgs.pkg-config pkgs.makeWrapper ];
        buildInputs = [ pkgs.sqlite ];
        # The tests need bubblewrap, pasta, Chromium and git at hand: run them in `nix develop`.
        doCheck = false;
        postInstall = ''
          mkdir -p $out/share/jardin
          cp -r ${./ui} $out/share/jardin/ui
          cp -r ${./agents} $out/share/jardin/agents
          # The binary carries what it runs with, so `nix run .#server` works as well as `serve`.
          mv $out/bin/jardin $out/bin/jardin-unwrapped
          makeWrapper $out/bin/jardin-unwrapped $out/bin/jardin \
            ${pkgs.lib.concatStringsSep " " (
              [ "--prefix" "PATH" ":" (pkgs.lib.makeBinPath (runtimeInputs pkgs)) ]
              ++ pkgs.lib.optionals (linux pkgs) [
                "--set-default" "JARDIN_AGY" "${agy pkgs}/bin/agy"
                "--set-default" "JARDIN_PI" "${pi pkgs}/bin/pi"
                "--set-default" "JARDIN_CHROMIUM" "${pkgs.chromium}/bin/chromium"
                "--set-default" "JARDIN_AGY_SANDBOX" "${agySandbox pkgs}/bin/jardin-agy-sandbox"
                "--set-default" "JARDIN_PI_SANDBOX" "${piSandbox pkgs}/bin/jardin-pi-sandbox"
                "--set-default" "JARDIN_SANDBOX_ENV" "${sandboxEnv pkgs}"
                "--set-default" "JARDIN_SANDBOX_CLOSURE" "${pkgs.closureInfo { rootPaths = [ (sandboxEnv pkgs) ]; }}/store-paths"
              ]
            )}
        '';
        meta.mainProgram = "jardin";
      };

      # What commands in the chat model's shell sandbox can use (crates/tools). Only this and
      # what it needs (its closure) are visible in there, read-only.
      sandboxEnv = pkgs: pkgs.buildEnv {
        name = "jardin-sandbox-env";
        paths = with pkgs; [
          bashInteractive coreutils findutils gnugrep gnused gawk diffutils patch
          gnutar gzip bzip2 xz zstd zip unzip file which tree less procps util-linux
          curl wget git jq sqlite bc cacert
          gcc gnumake pkg-config
          zlib openssl libffi
          nodejs
          (python3.withPackages (ps: [ ps.numpy ps.requests ps.pillow ps.pip ps.setuptools ps.wheel ]))
        ];
        extraOutputsToInstall = [ "out" "dev" "lib" ];
        pathsToLink = [ "/bin" "/etc" "/lib" "/include" "/share" ];
      };

      # ------------------------------------------------------------ code sessions (Linux)
      agy = pkgs: (import nixpkgs-agy {
        inherit (pkgs.stdenv.hostPlatform) system;
        config.allowUnfreePredicate = p: nixpkgs.lib.getName p == "antigravity-cli";
      }).antigravity-cli;
      pi = pkgs: nixpkgs-pi.legacyPackages.${pkgs.stdenv.hostPlatform.system}.pi-coding-agent;

      prTool = pkgs: pkgs.writeShellApplication {
        name = "pr"; runtimeInputs = with pkgs; [ git jq curl coreutils gawk gnused ]; text = builtins.readFile ./sandbox/pr.sh;
      };
      # git's credential helper in a session's sandbox: asks the session's Jardin socket for the
      # OAuth credential for an attached repository (trusted sessions only).
      credTool = pkgs: pkgs.writeShellApplication {
        name = "git-credential-jardin"; runtimeInputs = with pkgs; [ jq curl coreutils ]; text = builtins.readFile ./sandbox/git-credential-jardin.sh;
      };
      # What the agent (and its shell tool) can run inside a session's sandbox.
      agentTools = pkgs: with pkgs; [
        # Coreutils also ships `pr` (a text paginator). Resolve Jardin's helper first.
        (prTool pkgs) (credTool pkgs)
        bashInteractive coreutils findutils diffutils gnugrep gnused gawk gnutar gzip xz
        patch less which file git ripgrep fd jq curl wget nix socat procps python3
      ];
      agyTools = pkgs: agentTools pkgs ++ [
        (agy pkgs)
        (pkgs.writeShellScriptBin "xdg-open" ''
          # There's no browser in the sandbox: agy's sign-in link goes to a file the app shows.
          printf '%s\n' "$1" > "$AGY_STATE/open-url.txt"
          printf '\nOpen this in your browser:\n  %s\n\n' "$1" >&2
        '')
      ];
      piTools = pkgs: agentTools pkgs ++ [
        (pi pkgs) pkgs.nodejs pkgs.libwebp
        (pkgs.writeShellScriptBin "xdg-open" ''
          # There's no browser in the sandbox: pi's sign-in link is shown in its terminal.
          printf '\nOpen this in your browser:\n  %s\n\n' "$1" >&2
        '')
      ];

      # The launchers, from the reviewed scripts in sandbox/, with their store paths filled in.
      fill = pkgs: vars: file: builtins.replaceStrings (map (k: "@${k}@") (builtins.attrNames vars)) (builtins.attrValues vars) (builtins.readFile file);
      agySession = pkgs: pkgs.writeShellApplication {
        name = "jardin-agy-session";
        runtimeInputs = with pkgs; [ gnome-keyring coreutils socat ];
        text = builtins.readFile ./sandbox/agy-session.sh;
      };
      agySandbox = pkgs: pkgs.writeShellApplication {
        name = "jardin-agy-sandbox";
        runtimeInputs = with pkgs; [ bubblewrap coreutils ];
        text = fill pkgs {
          bash = "${pkgs.bashInteractive}"; coreutils = "${pkgs.coreutils}"; dbus = "${pkgs.dbus}";
          agySession = "${agySession pkgs}"; agyPath = pkgs.lib.makeBinPath (agyTools pkgs); nixpkgs = "${pkgs.path}";
        } ./sandbox/agy-sandbox.sh;
      };
      piSandbox = pkgs: pkgs.writeShellApplication {
        name = "jardin-pi-sandbox";
        runtimeInputs = [ pkgs.bubblewrap pkgs.coreutils pkgs.gawk (patchedPasst pkgs) ];
        text = fill pkgs {
          bash = "${pkgs.bashInteractive}"; coreutils = "${pkgs.coreutils}"; cacert = "${pkgs.cacert}";
          piPath = pkgs.lib.makeBinPath (piTools pkgs); nixpkgs = "${pkgs.path}";
          piForward = "${./agents/pi_forward.ts}";
          piImages = "${./agents/pi_images.ts}";
          piBackground = "${./agents/pi_background.ts}";
        } ./sandbox/pi-sandbox.sh;
      };

      # Programs the server runs, and the environment it needs, on Linux.
      runtimeInputs = pkgs: [ pkgs.git pkgs.python3 ] ++ pkgs.lib.optionals (linux pkgs) [
        pkgs.bubblewrap (patchedPasst pkgs) pkgs.xvfb-run pkgs.xorg-server pkgs.chromium
        (agySandbox pkgs) (piSandbox pkgs)
      ];
      runtimeEnv = pkgs: pkgs.lib.optionalString (linux pkgs) ''
        # Code sessions: the agy build the guard was checked against, and pi.
        export JARDIN_AGY="''${JARDIN_AGY:-${agy pkgs}/bin/agy}"
        export JARDIN_PI="''${JARDIN_PI:-${pi pkgs}/bin/pi}"
        export JARDIN_CHROMIUM="''${JARDIN_CHROMIUM:-${pkgs.chromium}/bin/chromium}"
        # The chat model's shell sandbox mounts only the store paths its programs need.
        if [ -z "''${JARDIN_SANDBOX_ENV:-}" ]; then
          export JARDIN_SANDBOX_ENV="${sandboxEnv pkgs}"
          export JARDIN_SANDBOX_CLOSURE="${pkgs.closureInfo { rootPaths = [ (sandboxEnv pkgs) ]; }}/store-paths"
        fi
      '';
    in
    {
      packages = forAllSystems (pkgs:
        let
          firefoxFlag = pkgs.lib.optionalString (linux pkgs) "--firefox=${pkgs.firefox}/bin/firefox";
          server = jardin pkgs;
        in
        rec {
          inherit server;

          # nix run .#serve  [-- extra arguments]: the server on 127.0.0.1:8787. Run from the
          # checkout, it uses the checkout's ui/ and agents/, so UI edits apply on reload.
          serve = pkgs.writeShellApplication {
            name = "jardin-serve";
            runtimeInputs = runtimeInputs pkgs;
            text = (runtimeEnv pkgs) + ''
              share=${server}/share/jardin
              ui="$share/ui"; agents="$share/agents"
              [ -f ./ui/index.html ] && ui=$PWD/ui
              [ -f ./agents/pi_live.ts ] && agents=$PWD/agents
              export JARDIN_UI="''${JARDIN_UI:-$ui}"
              export JARDIN_PI_LIVE_EXT="''${JARDIN_PI_LIVE_EXT:-$agents/pi_live.ts}"
              export JARDIN_PI_GOOGLE_EXT="''${JARDIN_PI_GOOGLE_EXT:-$agents/pi_google.ts}"
              export JARDIN_PI_SESSIONS_EXT="''${JARDIN_PI_SESSIONS_EXT:-$agents/pi_sessions.ts}"
              export JARDIN_PI_EXA_EXT="''${JARDIN_PI_EXA_EXT:-$agents/pi_exa.ts}"
              export JARDIN_PI_BACKGROUND_EXT="''${JARDIN_PI_BACKGROUND_EXT:-$agents/pi_background.ts}"
              export JARDIN_AGY_MCP="''${JARDIN_AGY_MCP:-$agents/agy_jardin_mcp.py}"
              exec ${server}/bin/jardin "$@"
            '';
          };

          # nix run .#plugin  [-- extra web-ext run args]: Firefox with the extension, in a
          # profile of its own, opening the app (signed in, through the link the server wrote).
          plugin = pkgs.writeShellApplication {
            name = "jardin-firefox";
            runtimeInputs = [ pkgs.web-ext ];
            text = ''
              dir=${./extension}
              [ -f ./extension/manifest.json ] && dir=./extension
              profile="''${JARDIN_PROFILE:-''${XDG_DATA_HOME:-$HOME/.local/share}/jardin/firefox-profile}"
              data="''${JARDIN_DATA:-''${XDG_DATA_HOME:-$HOME/.local/share}/jardin/server}"
              mkdir -p "$(dirname "$profile")"
              url="http://127.0.0.1:''${PORT:-8787}/"
              [ -r "$data/signin-url" ] && url="$(cat "$data/signin-url")"
              exec web-ext run --source-dir "$dir" ${firefoxFlag} \
                --firefox-profile "$profile" --profile-create-if-missing --keep-profile-changes \
                --start-url "$url" "$@"
            '';
          };

          # nix run .#sign  -> a signed .xpi in ./dist (AMO credentials in WEB_EXT_API_KEY/SECRET)
          sign = pkgs.writeShellApplication {
            name = "jardin-sign";
            runtimeInputs = [ pkgs.web-ext ];
            text = ''
              dir=${./extension}
              [ -f ./extension/manifest.json ] && dir=./extension
              : "''${WEB_EXT_API_KEY:?set WEB_EXT_API_KEY to your AMO JWT issuer (addons.mozilla.org/developers/addon/api/key/)}"
              : "''${WEB_EXT_API_SECRET:?set WEB_EXT_API_SECRET to your AMO JWT secret}"
              web-ext lint --source-dir "$dir"
              exec web-ext sign --channel=unlisted --source-dir "$dir" --artifacts-dir "''${JARDIN_DIST:-./dist}" "$@"
            '';
          };

          # nix run .#lint  -> the same checks AMO runs before signing
          lint = pkgs.writeShellApplication {
            name = "jardin-lint";
            runtimeInputs = [ pkgs.web-ext ];
            text = ''
              dir=${./extension}
              [ -f ./extension/manifest.json ] && dir=./extension
              exec web-ext lint --source-dir "$dir" "$@"
            '';
          };

          # nix build .#xpi  -> unsigned .xpi
          xpi = pkgs.runCommand "jardin-bridge.xpi" { nativeBuildInputs = [ pkgs.zip ]; } ''
            cd ${./extension} && zip -r -X "$out" .
          '';

          default = serve;
        } // pkgs.lib.optionalAttrs (linux pkgs) {
          agy-sandbox = agySandbox pkgs;
          pi-sandbox = piSandbox pkgs;
          agy-cli = agy pkgs;
          pi-cli = pi pkgs;
        });

      checks = forAllSystems (pkgs: pkgs.lib.optionalAttrs (linux pkgs) {
        session-pr = pkgs.runCommand "check-session-pr" { } ''
          for tools in '${pkgs.lib.makeBinPath (piTools pkgs)}' '${pkgs.lib.makeBinPath (agyTools pkgs)}'; do
            test "$(PATH="$tools" command -v pr)" = '${prTool pkgs}/bin/pr'
          done
          touch "$out"
        '';
      });

      apps = forAllSystems (pkgs:
        let p = self.packages.${pkgs.stdenv.hostPlatform.system}; in {
          serve = { type = "app"; meta.description = "The server on 127.0.0.1:8787"; program = "${p.serve}/bin/jardin-serve"; };
          plugin = { type = "app"; meta.description = "Firefox with the extension"; program = "${p.plugin}/bin/jardin-firefox"; };
          sign = { type = "app"; meta.description = "Sign the extension on AMO as unlisted"; program = "${p.sign}/bin/jardin-sign"; };
          lint = { type = "app"; meta.description = "Lint the extension like AMO does"; program = "${p.lint}/bin/jardin-lint"; };
          default = self.apps.${pkgs.stdenv.hostPlatform.system}.serve;
        });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [ cargo rustc clippy rustfmt rust-analyzer pkg-config web-ext nodejs curl socat libwebp ]
            ++ runtimeInputs pkgs ++ pkgs.lib.optional (linux pkgs) pkgs.firefox;
          shellHook = runtimeEnv pkgs;
        };
      });
    };
}
