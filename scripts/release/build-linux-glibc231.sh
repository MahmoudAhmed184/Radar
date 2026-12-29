#!/usr/bin/env bash
set -euo pipefail

# Build a Linux Rust package inside a glibc 2.31 container (Ubuntu 20.04 LTS) so produced
# binaries work across Debian 11+, Ubuntu 20.04+, RHEL 9+, Fedora, and Arch/CachyOS without
# zig cc / BoringSSL btls-sys CMake & assembly failures (#108).

PACKAGE=""
TARGET=""
IMAGE="${GLIBC231_IMAGE:-ubuntu:20.04}"
TARGET_DIR="${CARGO_TARGET_DIR:-target-glibc231}"
CARGO_CACHE_DIR="${CARGO_HOME:-${HOME}/.cargo}"
RUSTUP_CACHE_DIR="${RUSTUP_HOME:-${HOME}/.rustup}"
CARGO_JOBS="${CARGO_BUILD_JOBS:-2}"
CMAKE_JOBS="${CMAKE_BUILD_PARALLEL_LEVEL:-2}"

usage() {
    cat <<'EOF'
Usage: build-linux-glibc231.sh --package <pkg> --target <triple> [options]

Options:
  --package <pkg>          Workspace crate to build (radar-desktop or radar-server)
  --target <triple>        Rust target triple (x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu)
  --image <docker-image>   glibc 2.31 container image (default: ubuntu:20.04)
  --target-dir <dir>       Cargo target directory relative to repo root (default: target-glibc231)
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --package) PACKAGE="$2"; shift 2 ;;
        --target) TARGET="$2"; shift 2 ;;
        --image) IMAGE="$2"; shift 2 ;;
        --target-dir) TARGET_DIR="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "ERROR: unknown argument: $1" >&2; usage >&2; exit 1 ;;
    esac
done

if [[ -z "$PACKAGE" || -z "$TARGET" ]]; then
    echo "ERROR: --package and --target are required" >&2
    usage >&2
    exit 1
fi

REPO_ROOT="$(pwd)"
case "$TARGET" in
    x86_64-unknown-linux-gnu)
        RUSTFLAGS_ENV="CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS"
        ;;
    aarch64-unknown-linux-gnu)
        RUSTFLAGS_ENV="CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS"
        ;;
    *)
        echo "ERROR: unsupported Linux target triple: $TARGET" >&2
        exit 1
        ;;
esac

mkdir -p "$CARGO_CACHE_DIR" "$RUSTUP_CACHE_DIR"
if [[ "$TARGET_DIR" != /* ]]; then
    ABS_TARGET_DIR="${REPO_ROOT}/${TARGET_DIR}"
else
    ABS_TARGET_DIR="$TARGET_DIR"
fi
mkdir -p "$ABS_TARGET_DIR"

HOST_UID="$(id -u)"
HOST_GID="$(id -g)"

echo "Building ${PACKAGE} (${TARGET}) inside glibc 2.31 container (${IMAGE})..."

docker run --rm \
    -v "${REPO_ROOT}:/work" \
    -v "${ABS_TARGET_DIR}:/target" \
    -v "${CARGO_CACHE_DIR}:/cargo-home" \
    -v "${RUSTUP_CACHE_DIR}:/rustup-home" \
    -w /work \
    -e DEBIAN_FRONTEND=noninteractive \
    -e CARGO_HOME=/cargo-home \
    -e RUSTUP_HOME=/rustup-home \
    -e CARGO_TARGET_DIR=/target \
    -e CARGO_INCREMENTAL=0 \
    -e CARGO_BUILD_JOBS="${CARGO_JOBS}" \
    -e CMAKE_BUILD_PARALLEL_LEVEL="${CMAKE_JOBS}" \
    -e CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-16}" \
    -e "${RUSTFLAGS_ENV}=-C link-arg=-fuse-ld=lld" \
    -e RADAR_UPDATE_SERVER_URL="${RADAR_UPDATE_SERVER_URL:-}" \
    -e RADAR_UPDATE_PUBLIC_KEYS="${RADAR_UPDATE_PUBLIC_KEYS:-}" \
    -e RADAR_UPDATE_REVOKED_KEY_IDS="${RADAR_UPDATE_REVOKED_KEY_IDS:-}" \
    -e PACKAGE="${PACKAGE}" \
    -e TARGET="${TARGET}" \
    -e HOST_UID="${HOST_UID}" \
    -e HOST_GID="${HOST_GID}" \
    "${IMAGE}" \
    bash -lc '
        set -euo pipefail
        echo "Container glibc: $(ldd --version | sed -n "1p")"
        apt-get update -qq
        apt-get install -y -qq --no-install-recommends \
            build-essential ca-certificates clang curl git libclang-dev lld perl pkg-config

        # BoringSSL (btls-sys 0.5.6) requires CMake >= 3.22; Ubuntu 20.04 ships 3.16.3.
        # Install SHA-256 pinned official Kitware CMake binary for host arch.
        CMAKE_VER="3.31.6"
        case "${TARGET}" in
            x86_64-unknown-linux-gnu)
                CMAKE_ARCH="x86_64"
                CMAKE_SHA="5a1133ff103c71eb5120e2cc3de922733e7d8a26a98ae716397e8676adb367bf"
                ;;
            aarch64-unknown-linux-gnu)
                CMAKE_ARCH="aarch64"
                CMAKE_SHA="b4cc788d63112b2749b40627e719eb5d3b8ed8f00c36d77189f4019cfe64bc9e"
                ;;
        esac
        CMAKE_TGZ="/tmp/cmake-${CMAKE_VER}-linux-${CMAKE_ARCH}.tar.gz"
        curl -fsSL \
            "https://github.com/Kitware/CMake/releases/download/v${CMAKE_VER}/cmake-${CMAKE_VER}-linux-${CMAKE_ARCH}.tar.gz" \
            -o "${CMAKE_TGZ}"
        echo "${CMAKE_SHA}  ${CMAKE_TGZ}" | sha256sum -c -
        tar -xzf "${CMAKE_TGZ}" --strip-components=1 -C /usr/local
        rm -f "${CMAKE_TGZ}"
        cmake --version | sed -n "1p"

        export PATH="/cargo-home/bin:${PATH}"
        if ! command -v rustup >/dev/null 2>&1; then
            curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs \
                | sh -s -- -y --profile minimal --default-toolchain none
        fi
        rustup toolchain install --profile minimal
        rustup target add "${TARGET}"
        rustc --version
        cargo --version

        cargo build --release --locked --target "${TARGET}" -p "${PACKAGE}"

        BIN="/target/${TARGET}/release/${PACKAGE}"
        ls -lh "${BIN}"
        chown -R "${HOST_UID}:${HOST_GID}" /target "${BIN}" /cargo-home /rustup-home || true
    '

BIN_OUT="${ABS_TARGET_DIR}/${TARGET}/release/${PACKAGE}"
python3 "${REPO_ROOT}/scripts/release/verify-glibc.py" --max-glibc 2.31 "${BIN_OUT}"
