<div align="center">

# Vesta SR

**Versatile Enhanced Super-Temporal Accumulation**

*a temporal super-resolution upscaler for PC games — a drop-in FidelityFX API provider, in Rust*

[![License: MITNC-1.0](https://img.shields.io/badge/license-MITNC--1.0-red.svg)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust&logoColor=white)
![Vulkan](https://img.shields.io/badge/Vulkan-1.1%2B-005B94?logo=vulkan&logoColor=white)
![API](https://img.shields.io/badge/API-FidelityFX%20%2F%20FSR%203.1-8A2BE2)

</div>

Vesta SR takes the FSR 3.1 upscaler's place inside a game: the game loads `libamd_fidelityfx_vk.so`
(Linux) or `amd_fidelityfx_vk.dll` (Windows) where it expects its FidelityFX API provider, and its
scene comes out upscaled by Vesta SR's own temporal upscaler — no game change, no wrapper.

It started from Qualcomm's **Snapdragon Game Super Resolution 2** (GSR 2), a light upscaler made
for phones, reworked for PC games: dense foliage, fast camera turns, high ratios.

## Why *Vesta*

Vesta is the Roman goddess of the hearth, whose sacred flame was kept burning and never allowed to
go out — a history whose light carries from frame to frame. **V**ersatile **E**nhanced
**S**uper-**T**emporal **A**ccumulation.

## Why Vesta SR

- **Drop-in.** Speaks the FidelityFX API of FSR 3.1: the same entry points, descriptors, query
  answers and version identity a game expects. It is loaded where the game looks for its upscaler.
- **Temporal, not naive.** Jittered inputs are reprojected with the game's motion vectors, merged
  into a persistent history and stabilized; the history is clipped against the new frame so ghosts
  do not linger.
- **Light.** A small, self-contained provider: one shared object, one settings file, one log.
- **Rust.** The upscaler, the FidelityFX C ABI, the Vulkan backend and the shaders' host side.
- **Honest provenance.** The upscaler's lineage is Qualcomm's GSR 2, reworked heavily for PC games.

## Status

The Vulkan upscaler and its FidelityFX API provider are implemented: FSR 3.1 upscale contexts, the
upscaler's queries, `vesta.ini`, the log, and the upscaler's passes — convert, motion, upscale,
sharpen — plus the experimental Relight ambient occlusion / GI passes.

The output is verified against the reference implementation: the same output hash from the FFX API
harness on an Intel Arc B580 (Mesa Vulkan 1.4):

| run | hash | PSNR vs scene at output size |
|---|---|---|
| panning (7 render px/frame) | `adc1ebcd` | 23.92 dB (bilinear: 19.22 dB) |
| still | `b8e9cdca` | 26.38 dB |
| jittered | `40924122` | 24.77 dB |

## Build

```sh
cargo build --release
```

writes `target/release/libamd_fidelityfx_vk.so`. Needs Rust 1.85 or newer; the tests need a Vulkan
1.1 device.

```sh
cargo test --release   # 14 tests: FFX ABI layouts, settings defaults, formatters, shader blobs
```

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
