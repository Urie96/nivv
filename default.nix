# Rust rewrite of nivv. Runtime deps mirror the old Python wrapper: `git` for
# github_tag / git sources and `nix` for nix-prefetch-url / nix-build.
# `skopeo` and `nix-prefetch-docker` (image sources) are deliberately not in
# PATH: only projects that pin container images need them.
{
  lib,
  rustPlatform,
  makeWrapper,
  git,
  nix,
}:

rustPlatform.buildRustPackage {
  pname = "nivv";
  version = "0.1.0";

  src = ./.;

  cargoLock.lockFile = ./Cargo.lock;

  nativeBuildInputs = [ makeWrapper ];

  postInstall = ''
    wrapProgram $out/bin/nivv --prefix PATH : ${lib.makeBinPath [ git nix ]}
  '';

  meta = {
    description = "niv fork that can also track GitHub tags/releases, npm, pypi and docker sources";
    mainProgram = "nivv";
    platforms = lib.platforms.unix;
  };
}
