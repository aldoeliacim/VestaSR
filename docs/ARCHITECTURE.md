# Architecture

## Modules

| file | |
|---|---|
| `src/ffx.rs` | the FidelityFX API's C ABI: headers, descriptors, resources (the SDK's types, laid out as the C headers) |
| `src/provider.rs` | the exported `ffx*` entry points and their state |
| `src/frame.rs` | an FSR 3.1 upscale dispatch -> a `VestaFrameVk`; the format and layout helpers |
| `src/upscaler.rs` | the Vulkan upscaler: device functions, pipelines, images, passes, dispatch |
| `src/constants.rs` | the passes' uniform buffer contents and their fill |
| `src/settings.rs` | `VestaSettings` and its defaults |
| `src/platform.rs` | `vesta.ini`, the log, configuration, stats |
| `src/shaders.rs`, `src/shaders/*.spv` | the compiled shaders (SPIR-V), embedded |
| `shaders/*.hlsl` | the shaders' source |

## The upscaler

`Upscaler::new` loads the device functions through the game's `vkGetDeviceProcAddr` (and the three
physical-device functions from the Vulkan loader), creates the descriptor set layout and pipeline
layout (shifts 0 / 10 / 20 / 30), the pipelines and the descriptor pool, and the UBO ring.

`Upscaler::dispatch(f, force_reset)` records the passes into `f.cb`:

    convert (render size) -> motion (render size) -> upscale (output size) -> sharpen (output size)

with the experimental Relight AO/GI passes before them when enabled (prepass, lookup table,
depth mips, main pass, filter, temporal smoothing, CACAO, compose). One descriptor set per pass
from a ring rewritten 64 frames later; the constants in a uniform buffer ring alongside. Internal
images stay in GENERAL; the game's images are moved to the layouts the passes need and back to
the layouts they came in.

## Verification

The FFX API harness creates a windowless Vulkan device, loads a provider's shared object, makes an
upscale context and dispatches 40 frames of a synthetic scene (960x536 -> 1920x1080), then prints
the output hash and PSNR against the scene drawn at output size. Vesta SR produces the reference
output hash for the panning run (adc1ebcd, PSNR 23.92 dB), the still run (b8e9cdca, 26.38 dB) and
the jittered run (40924122, 24.77 dB).
