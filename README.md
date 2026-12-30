<div align="center">

# VestaSR

**Versatile Enhanced Super-Temporal Accumulation**

*a temporal super-resolution upscaler for PC games — a drop-in FidelityFX API provider, in Rust*

[![License: MITNC-1.0](https://img.shields.io/badge/license-MITNC--1.0-red.svg)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust&logoColor=white)
![Vulkan](https://img.shields.io/badge/Vulkan-1.1%2B-005B94?logo=vulkan&logoColor=white)
![API](https://img.shields.io/badge/API-FidelityFX%20%2F%20FSR%203.1-8A2BE2)

</div>

VestaSR takes the FSR 3.1 upscaler's place inside a game: the game loads `libamd_fidelityfx_vk.so`
(Linux) or `amd_fidelityfx_vk.dll` (Windows) where it expects its FidelityFX API provider, and its
scene comes out upscaled by VestaSR's own temporal upscaler — no game change, no wrapper. The same
Windows DLL also serves as `amd_fidelityfx_dx12.dll` (DirectX 12), `nvngx.dll` (DLSS's place on
DirectX 11) and `libxess.dll` (XeSS's place on DirectX 12).

It started from Qualcomm's **Snapdragon Game Super Resolution 2** (GSR 2), a light upscaler made
for phones, reworked for PC games: dense foliage, fast camera turns, high ratios.

## Why VestaSR

- **Drop-in.** Speaks the FidelityFX API of FSR 3.1: the same entry points, descriptors, query
  answers and version identity a game expects. It is loaded where the game looks for its upscaler.
- **Temporal, not naive.** Jittered inputs are reprojected with the game's motion vectors, merged
  into a persistent history and stabilized; the history is clipped against the new frame so ghosts
  do not linger.
- **Light.** A small, self-contained provider: one shared object, one settings file, one log.
- **Rust.** The upscaler, the FidelityFX C ABI, the Vulkan backend and the shaders' host side.
- **Honest provenance.** The upscaler's lineage is Qualcomm's GSR 2, reworked heavily for PC games.

## Status

- **FidelityFX API provider** — D3D12 (Windows) and Vulkan upscale contexts: `ffxCreateContext`,
  `ffxConfigure`, `ffxQuery`, `ffxDispatch`, `ffxDestroyContext`, the FSR 3.1 quality and jitter
  queries, the version queries, `vesta.ini` and the log. With AMD's DLL alongside
  (`<name>.orig.dll`) the rest of the effects go to it, and the toggle/compare keys switch between
  the two.
- **Standalone D3D12 hosts** — keep the DLL in its own folder with `vesta.ini` and no
  `.orig.dll`. Settings and `vesta.log` are relative to the DLL, not the executable. For
  frame generation set `frame_gen=1` under `[vesta]` before loading the DLL. The host owns
  presentation; VestaSR accepts both Prepare and PrepareV2 for the effect. This is not a
  swap-chain replacement. `ffxQuery` (GetVersions) advertises Windows provider revision 2
  (`0x0056455354410002`) for upscaling and, when enabled, for standalone frame generation.
  Revision 1 predates PrepareV2 and the D3D12 overlay lifetime fix.
- **Upscalers** — D3D12 (DXIL, SM 6.0 with native 16-bit 6.2 variants), Vulkan (SPIR-V) and D3D11
  (SM 5.0, compiled with `D3DCompile` at run time): convert, motion, upscale, sharpen, plus the
  experimental Relight ambient occlusion / GI passes on D3D12 and Vulkan.
- **XeSS proxy** — `xessD3D12*` exports in place of Intel's `libxess.dll`.
- **NGX shim** — `NVSDK_NGX_D3D11_*` exports: DLSS's runtime on DirectX 11 (via OptiScaler).
- **Frame generation** — VestaSR's own in-between images in a frame generation context.
- **F7 overlay** — the in-game menu (settings, debug views, performance graph), drawn into the
  game's frame on D3D12 or in a layered window of its own.
- **OptiScaler plugin** — `OptiPluginInit`: VestaSR's own tab in OptiScaler's menu.

The output is verified against the reference implementation: the same output hash from the FFX API
harness on an Intel Arc B580 (Mesa Vulkan 1.4):

| run | hash | PSNR vs scene at output size |
|---|---|---|
| panning (7 render px/frame) | `adc1ebcd` | 23.92 dB (bilinear: 19.22 dB) |
| still | `b8e9cdca` | 26.38 dB |
| jittered | `40924122` | 24.77 dB |

## Install

Release builds are on the [releases page](https://github.com/aldoeliacim/VestaSR/releases):

- **Windows** — `VestaSR-v<version>-windows.zip`: `amd_fidelityfx_vk.dll` (it also serves as
  `amd_fidelityfx_dx12.dll`, `nvngx.dll` and `libxess.dll`) and `vesta-loader.exe`. Run
  `vesta-loader.exe`, pick the game's folder (or one of the Steam games it finds) and press
  *Install VestaSR*; it backs up the game's FidelityFX DLL into `vesta-backup\` first and can
  restore it. From a terminal: `powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -Dir "<game folder>"`.
- **Linux** — `VestaSR-v<version>-linux.tar.gz`: `libamd_fidelityfx_vk.so`, and
  `scripts/install.sh <game folder | Steam app id>` to put it where the game loads its FidelityFX
  library.
- Then turn on the game's FSR upscaling; `vesta.log` next to the library starts with
  `VestaSR <version> loaded from ...` when the game loads it. Settings live in `vesta.ini`
  ([docs/SETTINGS.md](docs/SETTINGS.md)).

## Build

```sh
cargo build --release
```

writes `target/release/libamd_fidelityfx_vk.so` (Linux) or `amd_fidelityfx_vk.dll` (Windows). Needs
Rust 1.85 or newer; the tests need a Vulkan 1.1 device.

The D3D12 shaders (DXIL) are compiled from `shaders/*.hlsl` by `scripts/build-shaders-dx12.sh`
(needs `dxc`; the blobs are committed under `src/shaders_dxil/`). The D3D11 shaders are compiled at
run time with the system's `D3DCompile`.

```sh
cargo test --release   # FFX ABI layouts, settings defaults, formatters, shader blobs
```

On Windows, `cargo test --test windows_provider --no-run` prints the test executable's path.
Put the release DLL alone in `vestasr/` beside that executable. Run the executable with
`--ignored frame_generation_is_opt_in`, then add the INI described above and run it separately
with `--ignored isolated_provider` and `--ignored first_direct` (D3D12 desktop, default menu).
Each process loads the actual DLL, not a statically linked copy.

## What it provides

- `ffxCreateContext`, `ffxConfigure`, `ffxQuery`, `ffxDispatch`, `ffxDestroyContext` for Vulkan
  upscale contexts (the FidelityFX API of FSR 3.1).
- The upscaler's queries: quality-mode upscale ratios, render resolution from quality mode, jitter
  phase count and offset, provider versions, GPU memory usage.
- Settings in `vesta.ini` next to the shared object, and a log in `vesta.log`.
- Sharpening, auto-exposure handling, dynamic-resolution reactive masks and the Relight AO/GI
  (experimental).

## Layout

| file | |
|---|---|
| `src/ffx.rs` | the FidelityFX API's C ABI: headers, descriptors, resources |
| `src/provider.rs` | the exported `ffx*` entry points and their state |
| `src/frame.rs` | an FSR 3.1 upscale dispatch → the upscaler's frame description |
| `src/upscaler.rs` | the Vulkan upscaler: pipelines, images, passes, dispatch |
| `src/constants.rs` | the passes' uniform buffer contents |
| `src/settings.rs` | the settings struct and defaults |
| `src/platform.rs` | ini, log, configuration |
| `src/shaders.rs`, `src/shaders/*.spv` | the compiled shaders (SPIR-V), embedded |
| `shaders/*.hlsl` | the shaders' source |
| `docs/ARCHITECTURE.md` | how the modules and passes fit together |

## Licence

MITNC-1.0 (MIT + NO CLAUDE License). See [LICENSE](LICENSE).
