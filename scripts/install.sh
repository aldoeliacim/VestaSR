#!/usr/bin/env bash
# Installs Vesta SR into a game on Linux: a native game that loads libamd_fidelityfx_vk.so, or a Windows game run
# through Proton (SteamOS) that loads one of the FidelityFX DLLs - install.ps1's counterpart.
#   install.sh <folder | Steam app id> [--name libamd_fidelityfx_vk.so | amd_fidelityfx_dx12.dll |
#              amd_fidelityfx_loader_dx12.dll | amd_fidelityfx_vk.dll] [--build <folder>]
# The folder: the one with the game's FidelityFX library, or any folder above it (the game's install folder): the
# libraries are looked for below it. A Steam app id (the number in the store page's address): the game's install
# folder, found in Steam's libraries. For each of libamd_fidelityfx_vk.so (Vesta SR's Linux build: a native game
# that loads the FidelityFX API on Vulkan), amd_fidelityfx_dx12.dll (FidelityFX SDK 1.1, FSR 3.1),
# amd_fidelityfx_loader_dx12.dll (SDK 2.x), amd_fidelityfx_vk.dll (FSR 3.1 on Vulkan) and
# amd_fidelityfx_upscaler_dx12.dll where the folder has neither of the first two DLLs (an SDK 2.x game with the
# loader built into its executable) found, the vendor's file is backed up to <folder>/vesta-backup/ (with its
# SHA-256), copied to <name>.orig.<ext> (what Vesta SR hands frame generation and the FSR toggle to) and replaced by
# Vesta SR - the Windows build (amd_fidelityfx_vk.dll) serves D3D12 and Vulkan alike. With none of them anywhere
# below the folder, Vesta SR goes in as --name alone (a game that loads it optionally). vesta.ini goes next to it
# (kept if already there). Run it again after a rebuild: the backups and the originals' copies are left as they are.
# Proton loads a game folder's DLL by itself (Wine has none of these names); leave PROTON_FSR4_UPGRADE off, it puts
# its own amd_fidelityfx_dx12.dll there.
set -euo pipefail

names=(amd_fidelityfx_dx12.dll amd_fidelityfx_loader_dx12.dll amd_fidelityfx_vk.dll)
upscaler=amd_fidelityfx_upscaler_dx12.dll
so_name=libamd_fidelityfx_vk.so
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
build="$here/../target/release"
name=""
dir=""
while [ $# -gt 0 ]; do
    case "$1" in
        --name|--build)
            [ $# -ge 2 ] || { echo "$1 needs a value" >&2; exit 1; }
            [ "$1" = --name ] && name="$2" || build="$2"
            shift 2 ;;
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) [ -z "$dir" ] || { echo "one folder or app id only: $1" >&2; exit 1; }; dir="$1"; shift ;;
    esac
done
[ -n "$dir" ] || {
    echo "usage: install.sh <folder | Steam app id> [--name <library>] [--build <folder>]" >&2; exit 1; }
case "$name" in
    ""|"$so_name"|"${names[0]}"|"${names[1]}"|"${names[2]}"|"$upscaler") ;;
    *) echo "unsupported --name: $name (one of $so_name ${names[0]} ${names[1]} ${names[2]})" >&2; exit 1 ;;
esac

# Vesta SR's builds: the Linux shared object (cargo build --release) and, for a Windows game, the DLL built for
# Windows (the same crate; the game loads its FidelityFX provider by that name)
so="$build/$so_name"
dll="$build/amd_fidelityfx_vk.dll"
[ -f "$so" ] || [ -f "$dll" ] || {
    echo "Vesta SR's build not found in $build (run 'cargo build --release' in the repository)" >&2; exit 1; }

# a copy beside the target, then a rename over it: never a half-written library
atomic_copy() {  # atomic_copy <source> <target>
    local tmp="$2.vesta-new.$$"
    if ! cp -f -- "$1" "$tmp"; then rm -f -- "$tmp"; return 1; fi
    mv -f -- "$tmp" "$2"
}
# (the version string the library carries: Vesta SR's, and not the vendor's own provider)
is_vesta() { grep -aq "Vesta SR" "$1"; }
is_vendor() {  # is_vendor <file> <so|dll>: AMD's own FidelityFX provider, before Vesta SR replaces it
    if [ "$2" = so ]; then grep -aq "ffxCreateContext" "$1"; else grep -aq "Advanced Micro Devices" "$1"; fi
}

# a Steam app id: its install folder, in whichever library holds it
if [[ "$dir" =~ ^[0-9]+$ ]] && [ ! -d "$dir" ]; then
    id="$dir"; dir=""
    for steam in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam"; do
        vdf="$steam/steamapps/libraryfolders.vdf"
        [ -f "$vdf" ] || continue
        while IFS= read -r lib; do
            acf="$lib/steamapps/appmanifest_$id.acf"
            [ -f "$acf" ] || continue
            sub="$(sed -n 's/^[[:space:]]*"installdir"[[:space:]]*"\(.*\)".*/\1/p' "$acf" | head -n 1)"
            [ -n "$sub" ] && [ -d "$lib/steamapps/common/$sub" ] && { dir="$lib/steamapps/common/$sub"; break 2; }
        done < <(sed -n 's/^[[:space:]]*"path"[[:space:]]*"\(.*\)".*/\1/p' "$vdf"; echo "$steam")
    done
    [ -n "$dir" ] || { echo "app $id is not installed in any Steam library found" >&2; exit 1; }
    echo "app $id: $dir"
fi
[ -d "$dir" ] || { echo "not found: $dir" >&2; exit 1; }

# the folder(s) holding a FidelityFX library, at or below the one given
found=()
while IFS= read -r d; do found+=("$d"); done < <(
    find "$dir" \( -iname "$so_name" -o -iname "${names[0]}" -o -iname "${names[1]}" -o -iname "${names[2]}" -o -iname "$upscaler" \) -type f \
        -printf '%h\n' 2>/dev/null | grep -v '/vesta-backup$' | sort -u)
if [ ${#found[@]} -gt 1 ]; then
    echo "FidelityFX libraries in more than one folder - run it again with the one the game loads:" >&2
    printf '  %s\n' "${found[@]}" >&2
    exit 1
fi
[ ${#found[@]} -eq 1 ] && dir="${found[0]}"

backup="$dir/vesta-backup"
targets=()
[ -f "$dir/$so_name" ] && targets+=("$so_name")
for n in "${names[@]}"; do [ -f "$dir/$n" ] && targets+=("$n"); done
# (the game loads the upscaler itself)
if [ ! -f "$dir/${names[0]}" ] && [ ! -f "$dir/${names[1]}" ] && [ -f "$dir/$upscaler" ]; then targets+=("$upscaler"); fi
if [ ${#targets[@]} -eq 0 ]; then
    # (installed alone, for a game that loads it optionally: the name it is loaded by)
    if [ -z "$name" ]; then
        if compgen -G "$dir/*.exe" > /dev/null; then name="${names[0]}"; else name="$so_name"; fi
    fi
    targets=("$name")
    echo "no FidelityFX library in $dir: Vesta SR alone as $name"
fi
for n in "${targets[@]}"; do
    target="$dir/$n"
    case "$n" in
        "$so_name") src="$so"; ext=so ;;
        *.dll) src="$dll"; ext=dll ;;
        *) echo "unsupported provider name: $n" >&2; exit 1 ;;
    esac
    if [ ! -f "$src" ]; then
        echo "Vesta SR's Windows build not found: $src (a Windows game loads a DLL; libamd_fidelityfx_vk.so serves a native Linux game)" >&2
        exit 1
    fi
    orig="$dir/${n%.*}.orig.$ext"
    if [ -f "$target" ] && [ ! -f "$orig" ]; then
        if is_vesta "$target"; then
            : # (Vesta SR there already, installed alone by an earlier run: an update; nothing of the vendor's to keep)
        else
            # the first install: AMD's file, before anything replaces it (no Authenticode check here: AMD's name in
            # the file, and not Vesta SR's)
            if ! is_vendor "$target" "$ext"; then
                echo "$target is not AMD's: restore the game's file first (Steam: Properties > Installed Files > Verify integrity of game files)" >&2
                exit 1
            fi
            mkdir -p "$backup"
            cp -- "$target" "$backup/$n"
            # (upper case, as install.ps1 writes it: either uninstall script reads it)
            sha256sum "$target" | cut -d ' ' -f 1 | tr 'a-f' 'A-F' > "$backup/$n.sha256"
            cp -- "$target" "$orig"
            echo "backed up $n to $backup, AMD's copy as $orig"
        fi
    fi
    atomic_copy "$src" "$target"
    echo "installed Vesta SR as $target"
done

ini="$dir/vesta.ini"
shipped="$here/../vesta.ini.example"
[ -f "$shipped" ] || { echo "vesta.ini.example not found: $shipped" >&2; exit 1; }
version=$(sed -nE 's/^[[:space:]]*version[[:space:]]*=[[:space:]]*([^[:space:]]+).*/\1/p' "$shipped" | head -1)
[ -n "$version" ] || { echo "vesta.ini.example has no version= line: $shipped" >&2; exit 1; }
if [ ! -f "$ini" ]; then
    atomic_copy "$shipped" "$ini"
else
    # (an ini kept from an earlier install: the defaults that changed since its version move to the new ones, a value
    # set by hand kept - each migration step belongs here, for an ini older than the version that changed it.
    # 0.1.0 is the first version: there is none yet)
    had=$(sed -nE 's/^[[:space:]]*version[[:space:]]*=[[:space:]]*([^[:space:]]+).*/\1/p' "$ini" | head -1)
    # (the version the settings are now for: the next update migrates from it)
    if [ -n "$had" ]; then
        sed -E -i "s/^[[:space:]]*version[[:space:]]*=.*$/version=$version/" "$ini"
    else
        sed -E -i "s/^([[:space:]]*\[vesta\][[:space:]]*)$/\1\nversion=$version/" "$ini"
    fi
fi
echo "settings: $ini; log: $dir/vesta.log"
