# Vesta SR

Vesta SR is a temporal upscaler for PC games, written in Rust and shipped as a **FidelityFX API
provider**: `libamd_fidelityfx_vk.so` on Linux, `amd_fidelityfx_vk.dll` on Windows. A game that
offers FSR 3.1 upscaling loads Vesta SR where it looks for its provider, and its scene is upscaled
through it, with no change to the game.

Its upscaler started from Qualcomm's **Snapdragon Game Super Resolution 2** (GSR 2), a light
upscaler made for phones, reworked for PC games: dense foliage, fast camera turns, high ratios.

## Status

The Vulkan upscaler and its FidelityFX API provider are implemented: FSR 3.1 upscale contexts, the
upscaler's queries, `vesta.ini`, the log, the upscaler's passes (convert, motion, upscale, sharpen,
and the experimental Relight ambient occlusion / GI). Its output matches the reference
implementation's bit for bit: the same output hash from the FFX API harness.

## Build

    cargo build --release

writes `target/release/libamd_fidelityfx_vk.so`. A Rust toolchain 1.85 or newer is needed; the
tests need a Vulkan 1.1 device.

## What it provides

- `ffxCreateContext`, `ffxConfigure`, `ffxQuery`, `ffxDispatch`, `ffxDestroyContext` for Vulkan
  upscale contexts (the FidelityFX API of FSR 3.1).
- The upscaler's queries: quality-mode ratios and render resolutions, jitter phase count and
  offset, provider versions, GPU memory usage.
- Settings in `vesta.ini` next to the shared object, and a log in `vesta.log`.

## Layout

| file | |
|---|---|
| `src/ffx.rs` | the FidelityFX API's C ABI: headers, descriptors, resources |
| `src/provider.rs` | the exported `ffx*` entry points and their state |
| `src/frame.rs` | an FSR 3.1 upscale dispatch -> the upscaler's frame description |
| `src/upscaler.rs` | the Vulkan upscaler: pipelines, images, passes, dispatch |
| `src/constants.rs` | the passes' uniform buffer contents |
| `src/settings.rs` | the settings struct and defaults |
| `src/platform.rs` | ini, log, configuration |
| `src/shaders.rs`, `shaders/*.hlsl` | the upscaler's shaders |

## Licence

MITNC-1.0 (MIT + NO CLAUDE License). See [LICENSE](LICENSE).
