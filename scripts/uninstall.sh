#!/usr/bin/env bash
# Removes Vesta SR from a folder install.sh (or install.ps1) installed it into: the game's files back from
# <folder>/vesta-backup/ (after a hash check) - AMD's, and Intel's libxess.dll - Vesta SR's own files removed.
#   uninstall.sh <folder>
set -euo pipefail

dir="${1:?usage: uninstall.sh <the folder install.sh installed into>}"
[ -d "$dir" ] || { echo "not found: $dir" >&2; exit 1; }
backup="$dir/vesta-backup"
# a copy beside the target, then a rename over it: never a half-written library
atomic_copy() {  # atomic_copy <source> <target>
    local tmp="$2.vesta-new.$$"
    if ! cp -f -- "$1" "$tmp"; then rm -f -- "$tmp"; return 1; fi
    mv -f -- "$tmp" "$2"
}
for n in libamd_fidelityfx_vk.so amd_fidelityfx_dx12.dll amd_fidelityfx_loader_dx12.dll amd_fidelityfx_vk.dll amd_fidelityfx_upscaler_dx12.dll libxess.dll; do
    target="$dir/$n"
    saved="$backup/$n"
    case "$n" in
        libxess.dll) orig="$dir/libxess_orig.dll" ;;
        *.so) orig="$dir/${n%.so}.orig.so" ;;
        *) orig="$dir/${n%.dll}.orig.dll" ;;
    esac
    if [ -f "$saved" ]; then
        want="$(tr -d '[:space:]' < "$saved.sha256" | tr 'A-F' 'a-f')"
        if [ "$(sha256sum "$saved" | cut -d ' ' -f 1)" != "$want" ]; then
            echo "the backup of $n does not match its hash: verify the game's files in Steam instead" >&2
            exit 1
        fi
        atomic_copy "$saved" "$target"
        rm -f -- "$orig"
        echo "restored the game's $n"
    elif [ -f "$target" ] && grep -aq "Vesta SR" "$target"; then
        if [ -f "$orig" ]; then
            # (no backup: the game's copy)
            mv -f -- "$orig" "$target"
            echo "restored the game's $n from its copy"
        else
            # (installed alone - no game file was there)
            rm -f -- "$target"
            echo "removed Vesta SR's $n"
        fi
    fi
done
rm -f -- "$dir/vesta.ini" "$dir/vesta.log"
echo "done (the backups, if any, stay in $backup)"
