# Nix derivation of nspire and nspired; flake.nix passes this repo as src. On NixOS, add the udev rule with
# services.udev.packages = [ nspire-driver ], and start nspired from the desktop session or a user unit.
{
  lib,
  stdenv,
  rustPlatform,
  pkg-config,
  aws-lc,
  src,
}:
let
  # buildRustPackage builds for an explicit target; its own releaseDir is local to the install hook.
  releaseDir = "target/${stdenv.hostPlatform.rust.cargoShortTarget}/release";
in
rustPlatform.buildRustPackage {
  pname = "nspire-driver";
  version = (lib.importTOML "${src}/Cargo.toml").workspace.package.version;
  inherit src;
  cargoLock.lockFile = "${src}/Cargo.lock";
  cargoBuildFlags = [
    "-p"
    "nspire-cli"
    "-p"
    "nspired"
  ];
  # nixpkgs builds Rust programs against its own AWS-LC (rustls, through nspire-update).
  nativeBuildInputs = [ pkg-config ];
  buildInputs = [ aws-lc ];
  # The mount tests need /dev/fuse, which the build sandbox does not have; CI runs them.
  doCheck = false;

  installPhase = ''
    runHook preInstall
    patchShebangs packaging/stage packaging/licenses
    packaging/stage / "$out" ${releaseDir}
    runHook postInstall
  '';

  meta = {
    description = "Plug-and-play support for TI-Nspire calculators";
    homepage = "https://github.com/MattFor/nspire-driver";
    license = lib.licenses.mit;
    mainProgram = "nspire";
    platforms = lib.platforms.linux;
  };
}
