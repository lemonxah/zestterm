{
  lib,
  stdenv,
  rustPlatform,
  pkg-config,
  patchelf,
  dejavu_fonts,
  desktop-file-utils,
  fontconfig,
  gitMinimal,
  libGL,
  libinput,
  libx11,
  libxcb,
  libxfixes,
  libxi,
  libxkbcommon,
  makeFontsConf,
  seatd,
  udev,
  vulkan-loader,
  wayland,
}:

let
  root = ../..;
  runtime = [
    libGL
    libinput
    libx11
    libxcb
    libxfixes
    libxi
    libxkbcommon
    seatd
    udev
    vulkan-loader
    wayland
  ];
in
rustPlatform.buildRustPackage {
  pname = "zestterm";
  version = (lib.importTOML (root + "/Cargo.toml")).package.version;

  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/LICENSE")
      (root + "/PROTOCOL.md")
      (root + "/build.rs")
      (root + "/config.toml")
      (root + "/crates")
      (root + "/pkg/stage.sh")
      (root + "/src")
      (root + "/zestterm-tty.sh")
      (root + "/zestterm.desktop")
      (root + "/zestterm.svg")
    ];
  };

  cargoLock.lockFile = root + "/Cargo.lock";

  nativeBuildInputs = [
    pkg-config
    patchelf
  ];
  buildInputs = runtime;
  nativeCheckInputs = [
    fontconfig
    gitMinimal
  ];
  env.FONTCONFIG_FILE = makeFontsConf { fontDirectories = [ dejavu_fonts ]; };
  nativeInstallCheckInputs = [ desktop-file-utils ];

  installPhase = ''
    runHook preInstall
    patchShebangs pkg/stage.sh
    pkg/stage.sh $out target/${stdenv.hostPlatform.rust.cargoShortTarget}/release
    install -Dm644 LICENSE $out/share/licenses/zestterm/LICENSE
    runHook postInstall
  '';

  postFixup = ''
    for program in $out/bin/*; do
      patchelf --add-rpath ${lib.makeLibraryPath runtime} "$program"
    done
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    $out/bin/zestterm --default-config > /dev/null
    desktop-file-validate $out/share/applications/*.desktop
  '';

  meta = {
    description = "GPU terminal emulator with tabs, panes, detachable sessions and a mode for text consoles";
    homepage = "https://github.com/lemonxah/zestterm";
    license = lib.licenses.mit;
    platforms = [ "x86_64-linux" ];
    mainProgram = "zestterm";
  };
}
