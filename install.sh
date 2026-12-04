#!/bin/sh
# Installer for sourcecraft-mcp (Linux and macOS).
#
#   curl -fsSL https://codeload.github.com/filipov-dev/sourcecraft-mcp/tar.gz/refs/heads/install | tar -xzO | sh
#   ... | tar -xzO | sh -s -- --version v0.2.0 --prefix "$HOME/.local"
#
# Downloads the release archive for this OS and CPU, verifies it against the
# release SHA256SUMS, and installs the `sourcecraft-mcp` binary into
# ~/.local/bin (or <prefix>/bin, or --bin-dir). No sudo. Running it again
# updates the binary in place.
#
# The list of releases (archive links and checksums) is filled in by the
# release pipeline in the copy published on the `install` branch. A copy
# without the list (for example, from the main branch) downloads that branch
# to read it.
set -eu

REPO_URL="https://github.com/filipov-dev/sourcecraft-mcp"
INSTALLER_URL="https://codeload.github.com/filipov-dev/sourcecraft-mcp/tar.gz/refs/heads/install"
BIN_NAME="sourcecraft-mcp"

# Release list: "<tag> <asset name> <sha256 or -> <url>" per line, newest
# release first. Filled in by the release pipeline; keep the markers.
# @@RELEASES_BEGIN@@
RELEASES='
v0.4.2 sourcecraft-mcp-v0.4.2-macos-universal.tar.gz c326d00b3ec79ae36027cb613846c730043b59d7930a0bb1412b6c1e9f5953e3 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.2/sourcecraft-mcp-v0.4.2-macos-universal.tar.gz
v0.4.2 sourcecraft-mcp-v0.4.2-linux-x86_64.tar.gz 6fa3ce2cb1bb177ad2532b457d605d4c5c45839116e78ba0ef27a49fec778119 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.2/sourcecraft-mcp-v0.4.2-linux-x86_64.tar.gz
v0.4.2 sourcecraft-mcp-v0.4.2-linux-aarch64.tar.gz 5741fc6124b3fa65e47182f21303c4c9a2b678c9f690b809b75e7de141894f57 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.2/sourcecraft-mcp-v0.4.2-linux-aarch64.tar.gz
v0.4.2 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.2/SHA256SUMS
v0.4.1 sourcecraft-mcp-v0.4.1-macos-universal.tar.gz 9d37e58db1fa3495614cba44f99f0efdb23dfdbdc295cfd8cc9ca73aa24fb5a4 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.1/sourcecraft-mcp-v0.4.1-macos-universal.tar.gz
v0.4.1 sourcecraft-mcp-v0.4.1-linux-x86_64.tar.gz 481cb98e12de1886c6cd4d7d980f8337231506b6ba862df49b50d36a4ecedf9d https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.1/sourcecraft-mcp-v0.4.1-linux-x86_64.tar.gz
v0.4.1 sourcecraft-mcp-v0.4.1-linux-aarch64.tar.gz 7bac72c5779618bec3b6fc9339fd15cba575e004f67d6ce2e73a529b11c833dc https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.1/sourcecraft-mcp-v0.4.1-linux-aarch64.tar.gz
v0.4.1 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.1/SHA256SUMS
v0.4.0 sourcecraft-mcp-v0.4.0-macos-universal.tar.gz fbefb103573c5ac5d35b6bf3595aa064583b76108437fb78c2413a677f88ab9b https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.0/sourcecraft-mcp-v0.4.0-macos-universal.tar.gz
v0.4.0 sourcecraft-mcp-v0.4.0-linux-x86_64.tar.gz 729ddd95d37078fd1daa981a2bca4ec4e2eaefbaa6528a689fee7bc1be2365b9 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.0/sourcecraft-mcp-v0.4.0-linux-x86_64.tar.gz
v0.4.0 sourcecraft-mcp-v0.4.0-linux-aarch64.tar.gz a7ac276071e0d8db2e251a17563be056e128b38daddc58dd0611b07f3dca7ea5 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.0/sourcecraft-mcp-v0.4.0-linux-aarch64.tar.gz
v0.4.0 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.4.0/SHA256SUMS
v0.3.2 sourcecraft-mcp-v0.3.2-macos-universal.tar.gz 0f72d2fe06744d0b07b6adf51907a1033339f2a03f46f615fc09c7be13eb510f https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.2/sourcecraft-mcp-v0.3.2-macos-universal.tar.gz
v0.3.2 sourcecraft-mcp-v0.3.2-linux-x86_64.tar.gz eace29feae8fbd20506589b191e9841f316a88b6ae10d0f3657c3f27701928e2 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.2/sourcecraft-mcp-v0.3.2-linux-x86_64.tar.gz
v0.3.2 sourcecraft-mcp-v0.3.2-linux-aarch64.tar.gz f319fba20d297bdf751a3798d092822f62aca7e03afb4871375c754e2d0c28e8 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.2/sourcecraft-mcp-v0.3.2-linux-aarch64.tar.gz
v0.3.2 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.2/SHA256SUMS
v0.3.1 sourcecraft-mcp-v0.3.1-macos-universal.tar.gz 0f0718cbf9332775acbe9d75bde90b5a568b53562014eecc78deb615e9c5baab https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.1/sourcecraft-mcp-v0.3.1-macos-universal.tar.gz
v0.3.1 sourcecraft-mcp-v0.3.1-linux-x86_64.tar.gz 7f4b121141686c3ab82cf94d326eb52d46902a84405cb185c1c3b5b0cbbbb2f5 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.1/sourcecraft-mcp-v0.3.1-linux-x86_64.tar.gz
v0.3.1 sourcecraft-mcp-v0.3.1-linux-aarch64.tar.gz 107af758f0f9244bf4c12b62b47b0da04c10cf382e99385fbf2f7f7f15e7d5d0 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.1/sourcecraft-mcp-v0.3.1-linux-aarch64.tar.gz
v0.3.1 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.1/SHA256SUMS
v0.3.0 sourcecraft-mcp-v0.3.0-macos-universal.tar.gz 62e645e109367a6774450059374026fe37cbadc2e1248ab3ebeeb03d8da62eb3 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.0/sourcecraft-mcp-v0.3.0-macos-universal.tar.gz
v0.3.0 sourcecraft-mcp-v0.3.0-linux-x86_64.tar.gz ec22e4795257e5512c7b8274cb6444f27a4e33bd219f5661aa37b3d2e17eda12 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.0/sourcecraft-mcp-v0.3.0-linux-x86_64.tar.gz
v0.3.0 sourcecraft-mcp-v0.3.0-linux-aarch64.tar.gz 958621723782927e1f19d840df2a8de267f42052b546a7039804c177a256260d https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.0/sourcecraft-mcp-v0.3.0-linux-aarch64.tar.gz
v0.3.0 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.3.0/SHA256SUMS
v0.2.0 sourcecraft-mcp-v0.2.0-macos-universal.tar.gz 11a3d6d04252d78d075d7b869572fd7983efea41006744f962c13420d93e332f https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.2.0/sourcecraft-mcp-v0.2.0-macos-universal.tar.gz
v0.2.0 sourcecraft-mcp-v0.2.0-linux-x86_64.tar.gz c0a7c0c1ecdf5bdf88196058215b9208088ab6ce7f27dbda4b3b16d945faf52c https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.2.0/sourcecraft-mcp-v0.2.0-linux-x86_64.tar.gz
v0.2.0 sourcecraft-mcp-v0.2.0-linux-aarch64.tar.gz bf8a7888f00ed01b53d7bbc211f4cded53bcf389a7a7f74ca8eb63d296b78761 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.2.0/sourcecraft-mcp-v0.2.0-linux-aarch64.tar.gz
v0.2.0 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.2.0/SHA256SUMS
v0.1.1 sourcecraft-mcp-v0.1.1-macos-universal.tar.gz 93ddfcc269d525d89be2c7471fe2f53a1f6893e41f9cf82e84026401f4a94b8c https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.1.1/sourcecraft-mcp-v0.1.1-macos-universal.tar.gz
v0.1.1 sourcecraft-mcp-v0.1.1-linux-x86_64.tar.gz 273c4157de233ddf52ae0f7b9e6503842912f31e158d6140c94390fb74d55292 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.1.1/sourcecraft-mcp-v0.1.1-linux-x86_64.tar.gz
v0.1.1 sourcecraft-mcp-v0.1.1-linux-aarch64.tar.gz f0d90f75c2cf380200b901bcb9b82c491a568e91b6e505d1f8d4fca213620d45 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.1.1/sourcecraft-mcp-v0.1.1-linux-aarch64.tar.gz
v0.1.1 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.1.1/SHA256SUMS
v0.1.0 sourcecraft-mcp-v0.1.0-macos-universal.tar.gz 76a3235cab1d517e7bc846dcd2484fc1c902b36dacdc27938aa9bf70f003fa91 https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.1.0/sourcecraft-mcp-v0.1.0-macos-universal.tar.gz
v0.1.0 sourcecraft-mcp-v0.1.0-linux-x86_64.tar.gz 504e72df1381741feb59177e74acf822832397a53d3d19eff8eaf1fb6401d52c https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.1.0/sourcecraft-mcp-v0.1.0-linux-x86_64.tar.gz
v0.1.0 sourcecraft-mcp-v0.1.0-linux-aarch64.tar.gz 0fc3ad540b1b8c2247787f7e270b81717895d50d129e5d8aa64e1536ba55931c https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.1.0/sourcecraft-mcp-v0.1.0-linux-aarch64.tar.gz
v0.1.0 SHA256SUMS - https://github.com/filipov-dev/sourcecraft-mcp/releases/download/v0.1.0/SHA256SUMS
'
# @@RELEASES_END@@

usage() {
  cat <<EOF
Install or update sourcecraft-mcp.

Usage: install.sh [options]

Options:
  --version <vX.Y.Z>  Install this release instead of the latest one.
  --prefix <dir>      Install into <dir>/bin (default: \$HOME/.local).
  --bin-dir <dir>     Install into <dir> exactly (overrides --prefix).
  --force             Reinstall even if this version is already installed.
  --list              List the available releases and exit.
  -h, --help          Show this help.

With curl:
  curl -fsSL $INSTALLER_URL | tar -xzO | sh -s -- --version v0.2.0
EOF
}

say() { printf '%s\n' "$*" >&2; }
err() { say "error: $*"; exit 1; }

# Everything runs inside main(): a partially downloaded script does nothing,
# because sh reads the whole function before calling it.
main() {
  VERSION=""
  PREFIX=""
  BIN_DIR=""
  FORCE=0
  LIST=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --version)
        [ $# -ge 2 ] || err "--version needs a value, for example --version v0.2.0"
        VERSION="$2"; shift 2 ;;
      --version=*) VERSION="${1#*=}"; shift ;;
      --prefix)
        [ $# -ge 2 ] || err "--prefix needs a directory"
        PREFIX="$2"; shift 2 ;;
      --prefix=*) PREFIX="${1#*=}"; shift ;;
      --bin-dir)
        [ $# -ge 2 ] || err "--bin-dir needs a directory"
        BIN_DIR="$2"; shift 2 ;;
      --bin-dir=*) BIN_DIR="${1#*=}"; shift ;;
      --force) FORCE=1; shift ;;
      --list) LIST=1; shift ;;
      -h | --help) usage; exit 0 ;;
      *) usage >&2; err "unknown option: $1" ;;
    esac
  done

  case "$VERSION" in
    "") ;;
    v*) ;;
    *) VERSION="v$VERSION" ;;
  esac
  if [ -n "$VERSION" ] && ! printf '%s' "$VERSION" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'; then
    err "invalid version '$VERSION' (expected vX.Y.Z)"
  fi

  if [ -z "$BIN_DIR" ]; then
    if [ -n "$PREFIX" ]; then
      BIN_DIR="${PREFIX%/}/bin"
    else
      [ -n "${HOME:-}" ] || err "HOME is not set; pass --prefix or --bin-dir"
      BIN_DIR="$HOME/.local/bin"
    fi
  fi

  # --- Tools -------------------------------------------------------------------
  # Test hooks (used by the project's CI, not needed otherwise):
  # SOURCECRAFT_MCP_INSTALL_TEST=1 allows file:// links in the release list,
  # SOURCECRAFT_MCP_INSTALL_RELEASES=<file> replaces the release list.
  TEST_MODE="${SOURCECRAFT_MCP_INSTALL_TEST:-0}"
  TEST_RELEASES="${SOURCECRAFT_MCP_INSTALL_RELEASES:-}"

  if command -v curl >/dev/null 2>&1; then
    DOWNLOADER=curl
  elif command -v wget >/dev/null 2>&1; then
    DOWNLOADER=wget
  else
    err "curl or wget is required"
  fi
  # download <url> <file>: HTTPS only (redirects too, with curl).
  download() {
    case "$1" in
      https://*) ;;
      file://*)
        [ "$TEST_MODE" = 1 ] || return 1
        cp "${1#file://}" "$2"
        return
        ;;
      *) return 1 ;;
    esac
    if [ "$DOWNLOADER" = curl ]; then
      curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL --retry 3 \
        --connect-timeout 20 -o "$2" "$1"
    else
      wget -q -O "$2" "$1"
    fi
  }

  if command -v sha256sum >/dev/null 2>&1; then
    sha256_of() { sha256sum "$1" | cut -d' ' -f1; }
  elif command -v shasum >/dev/null 2>&1; then
    sha256_of() { shasum -a 256 "$1" | cut -d' ' -f1; }
  else
    err "sha256sum or shasum is required"
  fi
  command -v tar >/dev/null 2>&1 || err "tar is required"

  # --- Platform ----------------------------------------------------------------
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Linux)
      case "$arch" in
        x86_64 | amd64) PLATFORM="linux-x86_64" ;;
        aarch64 | arm64) PLATFORM="linux-aarch64" ;;
        *) err "unsupported CPU '$arch' on Linux (x86_64 and aarch64 are supported); build from source: $REPO_URL" ;;
      esac
      ;;
    Darwin)
      # One universal binary for Apple silicon and Intel.
      PLATFORM="macos-universal"
      ;;
    *) err "unsupported OS '$os' (Linux and macOS are supported); build from source: $REPO_URL" ;;
  esac

  WORK="$(mktemp -d 2>/dev/null || mktemp -d -t sourcecraft-mcp)"
  trap 'rm -rf "$WORK"' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM

  # --- Release list --------------------------------------------------------------
  if [ -n "$TEST_RELEASES" ]; then
    cp "$TEST_RELEASES" "$WORK/releases"
  elif [ -n "$RELEASES" ]; then
    printf '%s\n' "$RELEASES" > "$WORK/releases"
  else
    say "Fetching the release list..."
    download "$INSTALLER_URL" "$WORK/installer.tar.gz" \
      || err "cannot download the release list from $INSTALLER_URL"
    tar -xzOf "$WORK/installer.tar.gz" > "$WORK/installer.sh" \
      || err "cannot unpack the release list"
    sed -n '/^# @@RELEASES_BEGIN@@$/,/^# @@RELEASES_END@@$/p' "$WORK/installer.sh" > "$WORK/releases"
  fi
  # Only well-formed lines: tag, asset name, checksum, URL.
  grep -E '^v[0-9][^ ]* [^ ]+ ([0-9a-f]{64}|-) [^ ]+$' "$WORK/releases" > "$WORK/releases.ok" || true
  [ -s "$WORK/releases.ok" ] || err "the release list is empty; see $REPO_URL/releases"

  if [ "$LIST" -eq 1 ]; then
    cut -d' ' -f1 "$WORK/releases.ok" | uniq
    exit 0
  fi

  if [ -z "$VERSION" ]; then
    # The list is ordered newest first.
    VERSION="$(head -n1 "$WORK/releases.ok" | cut -d' ' -f1)"
  fi
  ARCHIVE="$BIN_NAME-$VERSION-$PLATFORM.tar.gz"

  # lookup <asset name> -> "<sha256> <url>"
  lookup() {
    awk -v t="$VERSION" -v n="$1" '$1 == t && $2 == n { print $3, $4; exit }' "$WORK/releases.ok"
  }
  archive_entry="$(lookup "$ARCHIVE")"
  if [ -z "$archive_entry" ]; then
    if ! cut -d' ' -f1 "$WORK/releases.ok" | grep -qx "$VERSION"; then
      err "release $VERSION is not available for installation. Available: $(cut -d' ' -f1 "$WORK/releases.ok" | uniq | tr '\n' ' ')"
    fi
    err "release $VERSION has no archive for $PLATFORM"
  fi
  archive_sha="${archive_entry%% *}"
  archive_url="${archive_entry#* }"
  sums_entry="$(lookup SHA256SUMS)"
  [ -n "$sums_entry" ] || err "release $VERSION has no SHA256SUMS"
  sums_url="${sums_entry#* }"

  # --- Already installed? ----------------------------------------------------------
  target="$BIN_DIR/$BIN_NAME"
  if [ "$FORCE" -eq 0 ] && [ -x "$target" ]; then
    current="$("$target" --version </dev/null 2>/dev/null | awk '{ print $2 }' || true)"
    if [ "v$current" = "$VERSION" ]; then
      say "$BIN_NAME $VERSION is already installed in $BIN_DIR (use --force to reinstall)."
      exit 0
    fi
  fi

  # --- Download and verify ---------------------------------------------------------
  say "Downloading $ARCHIVE..."
  download "$archive_url" "$WORK/$ARCHIVE" || err "download failed: $archive_url"
  download "$sums_url" "$WORK/SHA256SUMS" || err "download failed: $sums_url"

  expected="$(awk -v n="$ARCHIVE" '{ f = $2; sub(/^\*/, "", f) } f == n { print $1; exit }' "$WORK/SHA256SUMS")"
  [ -n "$expected" ] || err "SHA256SUMS of $VERSION has no entry for $ARCHIVE"
  actual="$(sha256_of "$WORK/$ARCHIVE")"
  if [ "$actual" != "$expected" ]; then
    err "checksum mismatch for $ARCHIVE: got $actual, SHA256SUMS has $expected"
  fi
  if [ "$archive_sha" != "-" ] && [ "$archive_sha" != "$expected" ]; then
    err "checksum of $ARCHIVE in SHA256SUMS does not match the release list"
  fi
  say "Checksum OK (sha256 $actual)."

  # --- Install ---------------------------------------------------------------------
  mkdir "$WORK/unpacked"
  tar -xzf "$WORK/$ARCHIVE" -C "$WORK/unpacked" || err "cannot unpack $ARCHIVE"
  binary="$WORK/unpacked/$BIN_NAME-$VERSION-$PLATFORM/$BIN_NAME"
  [ -f "$binary" ] || err "$ARCHIVE does not contain $BIN_NAME"
  chmod 0755 "$binary"
  "$binary" --version </dev/null >/dev/null 2>&1 || err "the downloaded binary does not run on this system ($os $arch)"

  mkdir -p "$BIN_DIR" || err "cannot create $BIN_DIR"
  # Copy next to the target and rename: the swap is atomic, and a running
  # server keeps its old binary.
  tmp_target="$BIN_DIR/.$BIN_NAME.tmp.$$"
  cp "$binary" "$tmp_target" || err "cannot write to $BIN_DIR (pass --prefix or --bin-dir)"
  chmod 0755 "$tmp_target"
  mv -f "$tmp_target" "$target" || { rm -f "$tmp_target"; err "cannot replace $target"; }

  say "Installed $("$target" --version </dev/null) to $target"

  # --- PATH ----------------------------------------------------------------------
  case ":${PATH:-}:" in
    *":$BIN_DIR:"* | *":${BIN_DIR%/}:"*)
      found="$(command -v "$BIN_NAME" 2>/dev/null || true)"
      if [ -n "$found" ] && [ "$found" != "$target" ]; then
        say "warning: '$BIN_NAME' in PATH resolves to $found, not $target."
      fi
      ;;
    *)
      say ""
      say "warning: $BIN_DIR is not in PATH. Add it and open a new terminal:"
      case "${SHELL:-}" in
        */zsh) say "  echo 'export PATH=\"$BIN_DIR:\$PATH\"' >> ~/.zshrc" ;;
        */bash)
          if [ "$os" = Darwin ]; then
            say "  echo 'export PATH=\"$BIN_DIR:\$PATH\"' >> ~/.bash_profile"
          else
            say "  echo 'export PATH=\"$BIN_DIR:\$PATH\"' >> ~/.bashrc"
          fi
          ;;
        */fish) say "  fish_add_path '$BIN_DIR'" ;;
        *) say "  echo 'export PATH=\"$BIN_DIR:\$PATH\"' >> ~/.profile" ;;
      esac
      ;;
  esac

  say ""
  say "Next: register the server in an MCP client, for example:"
  say "  $BIN_NAME connect claude-code"
}

main "$@"
