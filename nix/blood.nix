# Blood, the compiler `just blood check` builds and tests blood/moq with.
#
# Not in nixpkgs, so this unpacks the release build. Bump `version` with `toolchain` in
# workspace.blood; the hashes are the release's SHA256SUMS.txt.
{ pkgs }:
let
  version = "0.0.30";
  assets = {
    x86_64-linux = {
      name = "linux-x86_64";
      hash = "sha256:634709a5df3dcea0b6922ad6d48c426cfe92987f1457c4a13e678ab4915cf1ab";
    };
    aarch64-linux = {
      name = "linux-arm64";
      hash = "sha256:db755c912a1de54152ba1cb7bebcc0cf7266356416df4f29e650df3bae96a387";
    };
    aarch64-darwin = {
      name = "macos-arm64";
      hash = "sha256:302e8fa1c7cdf15822870f8c4577eb7fd1f4796f06beedba6f545f2ac55007ed";
    };
  };
  asset = assets.${pkgs.stdenv.hostPlatform.system};
  # On Linux, blood links with the LLD beside Clang, else the host's /usr/bin/ld.lld.
  clang =
    if pkgs.stdenv.hostPlatform.isLinux then
      pkgs.llvmPackages.clang.override { inherit (pkgs.llvmPackages) bintools; }
    else
      pkgs.clang;
  wrapperArgs = [
    "--prefix"
    "PATH"
    ":"
    "${clang}/bin"
  ]
  # blood loads libLLVM itself, and on Linux would search the host's /usr/lib, whose libraries
  # need the host's glibc.
  ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
    "--set-default"
    "BLOOD_LIBLLVM"
    "${pkgs.lib.getLib pkgs.llvmPackages.libllvm}/lib/libLLVM.so"
  ];
in
pkgs.stdenv.mkDerivation {
  pname = "blood";
  inherit version;
  src = pkgs.fetchurl {
    url = "https://github.com/anomalyco/blood/releases/download/v${version}/blood-${version}-${asset.name}.tar.gz";
    inherit (asset) hash;
  };
  sourceRoot = ".";
  nativeBuildInputs = [
    pkgs.makeWrapper
  ]
  ++ pkgs.lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.patchelf;
  dontConfigure = true;
  dontBuild = true;
  # Stripping or shrinking RPATHs would change the prebuilt standard library in std-store,
  # which names its files by content.
  dontFixup = true;
  installPhase = ''
    runHook preInstall
    # blood finds std-store beside its own binary.
    mkdir -p $out/libexec/blood $out/bin
    cp -a . $out/libexec/blood
  ''
  + pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
    for bin in blood blood-dev; do
      patchelf --set-interpreter "$(cat $NIX_CC/nix-support/dynamic-linker)" $out/libexec/blood/$bin
    done
  ''
  # blood links through Clang. Only its own PATH gets one, so the shell's C compiler stays the
  # one mbx shares builds with.
  + ''
    makeWrapper $out/libexec/blood/blood $out/bin/blood ${pkgs.lib.escapeShellArgs wrapperArgs}
    runHook postInstall
  '';
}
