# Runtime deps: `git` for `tag = true` (github / git) and `nix` for
# nix-prefetch-url / nix-build. `skopeo` and `nix-prefetch-docker` (image
# sources) are deliberately not in PATH: only projects that pin container images
# need them.
#
# gitMinimal instead of git: nivv only ever runs `git ls-remote`, so the
# pythonSupport / sendEmailSupport / docs of the full git are dead weight
# (387 MiB -> 154 MiB of closure, i.e. 482 -> 257 MiB for nivv). ssh remotes
# still work as long as `ssh` is on PATH.
{
  lib,
  rustPlatform,
  makeWrapper,
  gitMinimal,
  nix,
}:

rustPlatform.buildRustPackage (finalAttrs: {
  pname = "nivv";
  version = "0.1.0";

  src = ./.;

  cargoLock.lockFile = ./Cargo.lock;

  # `--version` should print the name of the thing the user installed, so a
  # packager that overrides `version` only has to override `version`: finalAttrs
  # is re-evaluated on override, so this follows it.
  NIVV_VERSION = finalAttrs.version;

  nativeBuildInputs = [ makeWrapper ];

  postInstall = ''
    wrapProgram $out/bin/nivv --prefix PATH : ${lib.makeBinPath [ gitMinimal nix ]}
  '';

  meta = {
    description = "niv fork that can also track GitHub tags/releases, npm, pypi and docker sources";
    mainProgram = "nivv";
    platforms = lib.platforms.unix;
  };
})
