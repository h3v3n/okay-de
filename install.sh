#!/usr/bin/env bash
# OKay DE - system installer (Alpha/Beta).
#
# Builds the workspace (okay-de, okay-files, okay-term) and installs:
#   $PREFIX/bin/{okay-de,okay-files,okay-term}
#   /usr/share/wayland-sessions/okay-de.desktop        (session for SDDM / GDM / greetd)
#   /usr/share/applications/{okay-files,okay-term}.desktop
#   /usr/share/icons/{okay-icons,okay-cursors}
#   /usr/share/okay-de/{cursors/,version}
#   /usr/share/xdg-desktop-portal/okayde-portals.conf
#   /etc/pam.d/okay-de                                  (lock screen password check)
#
# Usage examples:
#   sudo ./install.sh                         # build + install to /usr/local
#   ./install.sh --no-build --destdir=/mnt    # ISO installer: prebuilt binaries into a target root
#   sudo ./install.sh --uninstall
set -euo pipefail

PREFIX="/usr/local"
DESTDIR=""
DO_BUILD=1
UNINSTALL=0
CARGO_PROFILE="release"

SRC_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BINARIES=(okay-de okay-files okay-term)
APP_DESKTOPS=(okay-files.desktop okay-term.desktop)

# Data paths are fixed: okay-de looks in /usr/share/... (and /usr/local/share/...).
SESSIONS_DIR="/usr/share/wayland-sessions"
APPS_DIR="/usr/share/applications"
ICONS_DIR="/usr/share/icons"
DATA_DIR="/usr/share/okay-de"
PORTALS_DIR="/usr/share/xdg-desktop-portal"
PAM_FILE="/etc/pam.d/okay-de"

usage() {
    cat <<EOF
Usage: $0 [options]

  --prefix=DIR    Binary prefix (default: /usr/local -> /usr/local/bin)
  --destdir=DIR   Install into a staging / target root (e.g. /mnt). Root not required for writable dirs.
  --no-build      Do not run cargo; use existing target/${CARGO_PROFILE}/ binaries
  --uninstall     Remove the installed files
  -h, --help      Show this help

Environment:
  OKAY_DE_VERSION Version string written to ${DATA_DIR}/version (default: git describe / "local")
EOF
}

die() { echo "install.sh: error: $*" >&2; exit 1; }
info() { echo "==> $*"; }
warn() { echo "install.sh: warning: $*" >&2; }

for arg in "$@"; do
    case "$arg" in
        --prefix=*)  PREFIX="${arg#*=}" ;;
        --destdir=*) DESTDIR="${arg#*=}" ;;
        --no-build)  DO_BUILD=0 ;;
        --uninstall) UNINSTALL=1 ;;
        --system)    ;; # default mode, accepted for clarity
        -h|--help)   usage; exit 0 ;;
        *)           usage >&2; die "unknown option: $arg" ;;
    esac
done

[[ "$PREFIX" == /* ]] || die "--prefix must be an absolute path"
[[ -z "$DESTDIR" || "$DESTDIR" == /* ]] || die "--destdir must be an absolute path"
DESTDIR="${DESTDIR%/}"
BIN_DIR="${PREFIX%/}/bin"

check_root() {
    if [[ -z "$DESTDIR" && $EUID -ne 0 ]]; then
        die "system install needs root - run with sudo (or use --destdir=...)"
    fi
}

uninstall() {
    check_root
    local b d
    for b in "${BINARIES[@]}"; do rm -f -- "${DESTDIR}${BIN_DIR}/$b"; done
    rm -f -- "${DESTDIR}${SESSIONS_DIR}/okay-de.desktop" "${DESTDIR}${PORTALS_DIR}/okayde-portals.conf"
    if [[ -f "${DESTDIR}${PAM_FILE}" ]] && grep -q "Installed by OKay DE install.sh" "${DESTDIR}${PAM_FILE}"; then
        rm -f -- "${DESTDIR}${PAM_FILE}"
    fi
    for d in "${APP_DESKTOPS[@]}"; do rm -f -- "${DESTDIR}${APPS_DIR}/$d"; done
    rm -rf -- "${DESTDIR}${ICONS_DIR}/okay-icons" "${DESTDIR}${ICONS_DIR}/okay-cursors" "${DESTDIR}${DATA_DIR}"
    info "OKay DE removed."
}

build() {
    command -v cargo >/dev/null 2>&1 || die "cargo not found (install rust) or use --no-build"
    local locked=()
    [[ -f "$SRC_DIR/Cargo.lock" ]] && locked=(--locked)
    info "Building OKay DE (cargo build --${CARGO_PROFILE} --workspace ${locked[*]})"
    # Build as the invoking user when run via sudo, so target/ stays user-owned.
    if [[ $EUID -eq 0 && -n "${SUDO_USER:-}" && "${SUDO_USER}" != root ]]; then
        sudo -u "$SUDO_USER" -H -- cargo build --manifest-path "$SRC_DIR/Cargo.toml" \
            --"$CARGO_PROFILE" --workspace "${locked[@]}"
    else
        cargo build --manifest-path "$SRC_DIR/Cargo.toml" --"$CARGO_PROFILE" --workspace "${locked[@]}"
    fi
}

detect_version() {
    if [[ -n "${OKAY_DE_VERSION:-}" ]]; then
        printf '%s\n' "$OKAY_DE_VERSION"
    elif command -v git >/dev/null 2>&1 && git -C "$SRC_DIR" rev-parse --git-dir >/dev/null 2>&1; then
        git -C "$SRC_DIR" -c safe.directory='*' describe --tags --always --dirty 2>/dev/null || echo local
    else
        echo local
    fi
}

install_tree() {
    # install_tree SRC DEST - copy a directory tree with 755 dirs / 644 files.
    local src="$1" dest="$2"
    [[ -d "$src" ]] || return 0
    rm -rf -- "$dest"
    install -d -m755 "$dest"
    cp -R --no-preserve=ownership,mode -- "$src/." "$dest/"
    find "$dest" -type d -exec chmod 755 {} +
    find "$dest" -type f -exec chmod 644 {} +
}

do_install() {
    check_root
    [[ $DO_BUILD -eq 1 ]] && build

    local target_dir="$SRC_DIR/target/$CARGO_PROFILE" b d
    for b in "${BINARIES[@]}"; do
        [[ -x "$target_dir/$b" ]] || die "missing binary $target_dir/$b (build first or drop --no-build)"
    done

    info "Installing binaries to ${DESTDIR}${BIN_DIR}"
    for b in "${BINARIES[@]}"; do
        install -Dm755 "$target_dir/$b" "${DESTDIR}${BIN_DIR}/$b"
    done

    info "Installing Wayland session to ${DESTDIR}${SESSIONS_DIR}/okay-de.desktop"
    install -d -m755 "${DESTDIR}${SESSIONS_DIR}"
    # Absolute Exec/TryExec: display managers may not have $PREFIX/bin in PATH.
    sed -e "s|^Exec=okay-de|Exec=${BIN_DIR}/okay-de|" \
        -e "s|^TryExec=okay-de\$|TryExec=${BIN_DIR}/okay-de|" \
        "$SRC_DIR/okay-de.desktop" > "${DESTDIR}${SESSIONS_DIR}/okay-de.desktop"
    chmod 644 "${DESTDIR}${SESSIONS_DIR}/okay-de.desktop"

    info "Installing application entries to ${DESTDIR}${APPS_DIR}"
    for d in "${APP_DESKTOPS[@]}"; do
        [[ -f "$SRC_DIR/$d" ]] && install -Dm644 "$SRC_DIR/$d" "${DESTDIR}${APPS_DIR}/$d"
    done

    info "Installing xdg-desktop-portal config"
    install -Dm644 "$SRC_DIR/okayde-portals.conf" "${DESTDIR}${PORTALS_DIR}/okayde-portals.conf"

    install_pam_service

    info "Installing icon and cursor themes"
    install_tree "$SRC_DIR/icons/okay-icons" "${DESTDIR}${ICONS_DIR}/okay-icons"
    install_tree "$SRC_DIR/cursors/okay-cursors" "${DESTDIR}${ICONS_DIR}/okay-cursors"
    rm -rf -- "${DESTDIR}${ICONS_DIR}/okay-cursors/src"   # SVG sources are not part of the theme
    install_tree "$SRC_DIR/cursors/packs" "${DESTDIR}${DATA_DIR}/cursors"

    install -d -m755 "${DESTDIR}${DATA_DIR}"
    detect_version > "${DESTDIR}${DATA_DIR}/version"
    chmod 644 "${DESTDIR}${DATA_DIR}/version"

    if [[ -z "$DESTDIR" ]]; then
        if command -v gtk-update-icon-cache >/dev/null 2>&1; then
            gtk-update-icon-cache -q -t -f "${ICONS_DIR}/okay-icons" || true
        fi
        if command -v update-desktop-database >/dev/null 2>&1; then
            update-desktop-database -q "${APPS_DIR}" || true
        fi
    fi

    check_runtime_deps
    info "OKay DE $(cat "${DESTDIR}${DATA_DIR}/version") installed (Alpha/Beta). Pick \"OKay DE\" in your display manager."
}

# PAM service for the lock screen: auth only, using the distro's standard stack (pam_unix,
# pam_faillock, ...). An existing admin-edited file is kept.
install_pam_service() {
    local target="${DESTDIR}${PAM_FILE}" pamd="${DESTDIR}/etc/pam.d" line
    if [[ -f "$target" ]] && ! grep -q "Installed by OKay DE install.sh" "$target"; then
        info "Keeping existing ${PAM_FILE}"
        return 0
    fi
    if [[ -f "$pamd/system-auth" ]]; then
        line="auth      include   system-auth"        # Arch, Fedora, Void, openSUSE
    elif [[ -f "$pamd/common-auth" ]]; then
        line="@include common-auth"                   # Debian / Ubuntu
    else
        warn "no system-auth/common-auth in $pamd - lock screen will fall back to unix_chkpwd"
        return 0
    fi
    info "Installing PAM service ${PAM_FILE}"
    install -d -m755 "$pamd"
    printf '#%%PAM-1.0\n# Installed by OKay DE install.sh - lock screen password verification.\n%s\n' \
        "$line" > "$target"
    chmod 644 "$target"
}

check_runtime_deps() {
    [[ -n "$DESTDIR" ]] && return 0   # can't check a foreign root reliably
    local missing=() t
    for t in wpctl nmcli bluetoothctl wl-copy grim rsvg-convert pkexec dbus-update-activation-environment Xwayland; do
        command -v "$t" >/dev/null 2>&1 || missing+=("$t")
    done
    if ((${#missing[@]})); then
        warn "optional runtime tools not found: ${missing[*]} (some panels/features will be limited)"
    fi
}

if [[ $UNINSTALL -eq 1 ]]; then
    uninstall
else
    do_install
fi
