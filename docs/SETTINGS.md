# Vesta SR settings (`vesta.ini`)

`vesta.ini` sits next to the library the game loads — `libamd_fidelityfx_vk.so` on Linux,
`amd_fidelityfx_vk.dll` (or the name it is installed under) on Windows — and `vesta.log` is
written beside it. The file is read when the library is loaded and read again whenever the host
asks for a reload. No key is polled: there are no F9/F10-style toggles in this version.

Format, as `src/platform.rs` reads it:

- `;` or `#` starts a comment line; a comment after a value needs a space or tab before it.
- `[vesta]` and `[debug]` are the two sections. Section and key names are case-insensitive.
- Values are trimmed; an empty or missing key means its default.
- Integers go through C's `strtol` with base 0, so `0x10` and `010` are accepted.
- Floats go through C's `atof`.
- Unknown keys are ignored.

## `[vesta]` — the settings you are likely to change

| Key | Default | Range | What it does |
| --- | --- | --- | --- |
| `version` | `0.1.0` | — | The Vesta SR version the file was written for. The install scripts read it and write it back; the library ignores it. |
| `enabled` | `1` | `0`, `1` | `1`: the game's FSR upscale option renders through Vesta SR. `0`: the provider refuses upscale contexts, so the game keeps its own upscaler — AMD's, which the install scripts keep beside yours as `<name>.orig.dll`. |
| `sharpness` | `0.6` | `0` – `1` | `0` soft, `0.6` the image as reconstructed, `1` sharpened. In motion the image is sharpened more, the higher the value. With `sharpen_mode=0` and `0.6` the sharpening pass is skipped (same cost as off). |
| `frame_weight` | `2.0` | `0.25` – `4` | The weight of each new frame against the accumulated image. Lower is steadier and smoother, with more trailing in motion; higher is crisper in motion, with more shimmer and noise. Below 1.5x the ratio the weight in use is halved at 1x (native AA) and eases back by 1.5x; the value in the file is kept. |
| `frame_weight_override` | `0` | `0`, `1` | `1`: `frame_weight` wins over the weight the game's FSR settings set (through the FidelityFX API's velocity factor and reactiveness scale). |
| `anti_shimmer` | `-1` | `-1`, `0` – `0.9` | Steadiness against shimmer in motion. `-1`: by the ratio, `0.6` up to 2x and `0.45` at 3x. `0`: off. A value sets it; anything above `0.9` is clamped to `0.9`. |
| `sharpen_mode` | `0` | `0` – `2` | `0` CAS (default); `1` RCAS (one strength for the three channels, its own pass at every ratio); `2` no sharpening and no sharpening pass. Any other value reads as `0`. |
| `debug_view` | `0` | `0` – `7` | `0` off. `1` – `7`: a diagnostic view of the upscale's decision instead of the sharpened output — `1` the motion vectors, `2` the new frame's share, `3` the stability, `4` clip / cut / confidence, `5` the reprojection error, `6` the reprojection warp, `7` the jitter pattern. With a view on, Relight and the fused sharpening are skipped. |
| `relight` | `0` | `0`, `1` | `1`: ambient occlusion and a one-bounce screen-space global illumination (experimental) applied to the game's colour before the upscale. Needs the game's depth; with no depth resource it is skipped. See the Relight keys below. |
| `game_sharpness` | `-1` | `-1`, `0`, `1` | `-1` or `0`: the `sharpness` in this file. `1`: the sharpness the game's upscale call carries, when it enables sharpening (clamped to `0` – `1`); the file's value is used when it does not. |
| `compare` | `0` | `0`, `1` | The side-by-side comparison from the start. Read into the configuration; not acted on yet in this version. |
| `ratio_quality` | `0` | `1` – `4` | The upscale ratio the FidelityFX API answers the Quality mode with, e.g. `ratio_quality=1.7`. `0` (or anything out of range) is the FSR 3.1 default, `1.5`. |
| `ratio_balanced` | `0` | `1` – `4` | Same, Balanced. Default `1.7`. |
| `ratio_performance` | `0` | `1` – `4` | Same, Performance. Default `2.0`. |
| `ratio_ultra_performance` | `0` | `1` – `4` | Same, Ultra Performance. Default `3.0`. |
| `curve` | the five points below | 2 – 8 points, each `x,y` in `[0, 1]`, strictly increasing in `x` | The image's tone curve, applied per channel through the points' natural cubic spline in `[0, 1]`. Default `0,0 0.1195,0.08962 0.2516,0.261 0.4858,0.522 1,1` (a darker low end, the mids slightly lifted). `0,0 1,1` is no curve. A malformed line is ignored. |
| `log_dispatches` | `3` if `[debug] enabled`, else `0` | integer | How many upscale dispatches `vesta.log` describes in full (sizes, jitter, sharpness, exposure, the descriptors' chain). Sizes are also logged for the first 32 changes. `0`: none. |
| `log_passes` | `0` | `0`, `1` | `1`: each pass's GPU time in the log. Read into the configuration; not acted on yet in this version. |
| `frame_gen_amd` | `0` | `0`, `1` | `1`: hand frame generation to AMD's frame-generation provider instead of Vesta SR's. Read into the settings; frame generation is not ported yet, so it has no effect. |

## The reconstruction's knobs

These feed the temporal reconstruction and the blend; the defaults are what the upscaler was tuned
with. Change one at a time.

| Key | Default | Range | What it does |
| --- | --- | --- | --- |
| `alpha_rest` | `0.1` | no clamp | Each new frame's share where nothing moves. Higher lets the new frame in sooner at rest. |
| `conf` | `0.05` | no clamp; `0` reads as `0.6` | The confidence at which the new frame's estimate is taken in full (a smoothstep from `0.05` up to this). |
| `gamma_rest` | `3.0` | `> 0`; `0` or less: the default | How far from the new frame's samples the accumulated image may stay at rest. |
| `width` | `0.8` | no clamp | The width of the reconstruction filter. Narrower toward 1.5x and below (0.875x of it), as it is from 2x up. |
| `react` | `1.0` | no clamp | How strongly the reactive mask shortens the history. |
| `reactive_scale` | `1.0` | no clamp | Multiplier on the reactive mask, after the game's own scaling. |
| `exposure_scale` | `1.0` | no clamp | Multiplier on the game's exposure, for the history's exposure matching. |
| `jitter_sign_x`, `jitter_sign_y` | `1.0` | `-1` or `1` | Flip the sign of the jitter's x or y, for a game that reports it inverted. |
| `mv_sign` | `1.0` | `-1` or `1` | Flip the sign of the motion vectors, for a game that reports them inverted. |
| `motion_gamma` | `1.5` | no clamp | The motion length's curve in the history's blend. |
| `motion_share` | `0.15` | no clamp | How much of the new frame moving pixels take. |
| `motion_minmax` | `0.0` | no clamp | The motion length's clamp; `0` off. |
| `motion_near` | `1.5` | no clamp | The motion length below which a pixel counts as slow motion (with `ramp_lo`, `ramp_hi`). |
| `change_scale` | `1.0` | no clamp | Scale on the change detection's threshold. |
| `split_clip` | `1.0` | no clamp | Scale on the history's clip box. |
| `share_far` | `0.2` | no clamp | Each new frame's share where none of its samples landed near the pixel; halved toward 3x. |
| `share_near` | `3.0` | no clamp | The samples' weight close to the pixel, against `share_far`. |
| `encode_power` | `0.5` | no clamp | The power the encoded domain's blend undoes. |
| `ramp_lo`, `ramp_hi` | `0.25`, `2.0` | pixels/frame, no clamp | The motion band in which the share goes from the rest's to `alpha_slow`. |
| `alpha_slow` | `0.15` | no clamp | The new frame's share in slow motion. |
| `temporal_clip_box` | `1` | `0`, `1` | At rest, the history's clip box from the luma's mean and spread over the frames, not the jittered 3x3 alone. |
| `up_thin_lock` | `1` | `0`, `1` | Lines one sample thin locked at rest and in slow motion: a wider clip box, less of the new frame. |
| `linear_blend` | `4` | `0` – `4` | The blend's domain: `0` encoded; `1` samples and blend in linear light, box and clip encoded; `2` Reinhard's domain; `3` `2` for the blend alone; `4` `1` for the blend alone. Out of range reads as `0`. |
| `history_sharpen` | `1.0` | `<= 0`: off | How far the history's resampling blur is made up in motion (fine moving detail). `0` off. |
| `fused_sharpen` | `1.0` | `<= 0`: off | The sharpening term folded into the upscale's blend. `0` off: the separate sharpening pass alone. |
| `depth_stab` | `0.0` | `0` – `1` | Experimental: far content at rest or in slow motion made steadier. `0` off. |
| `depth_stab_from` | `30.0` | metres | The distance from which `depth_stab` applies (in full from twice it). |
| `history_10bit` | `1` | `0`, `1` | `1`: a 10-bit history format when the output allows it; `0`: 16-bit float. |
| `fp16` | `0` | `0`, `1` | `1`: the DirectX 12 main pass in native 16-bit. Read into the settings; the Vulkan path does not use it. |
| `auto_reactive` | `0.5` | no clamp | The reactive mask Vesta SR derives itself when the game supplies none. `0` off. |
| `stab_step` | `0.34` | `> 0.01` | The stability's step per frame. A value at or below `0.01` reads as `0.34`. |

## Relight: the AO / GI keys

Read from `[vesta]`. They only matter with `relight=1`; the passes are in `src/upscaler.rs` and the
shaders under `shaders/ao*.hlsl`.

| Key | Default | Range | What it does |
| --- | --- | --- | --- |
| `ao_radius` | `0.0` | view units | The rays' reach in the world. `0`: no limit. |
| `ao_screen` | `0.5` | `> 0.01`, at most `0.5` used | The rays' reach on screen, as a share of the screen's height. |
| `ao_strength` | `0.75` | `0` – `1` | The occlusion's strength (`pow(occlusion, ao_strength)`). |
| `gi_strength` | `2.0` | `0` – `4` | The one-bounce global illumination's strength. `0`: none. |
| `gi_dark` | `1.0` | `0` – `4` | The bounce light multiplied by this where the pixel is dark. |
| `gi_ceiling` | `2.0` | `0` – `4` | The bounce light added at most this many times the pixel's own colour (saturating); `0`: none. Keeps dark materials from being veiled by a bright surface's bounce. |
| `ao_temporal` | `1` | `0`, `1` | The temporal smoothing of the AO and the GI by the history's length (the AO's up to 15 frames, the GI's up to 31), less in motion. |
| `ao_spatial_radius` | `1.0` | `1` – `2` | The spatial filter's taps that far apart, in 2-pixel steps. |
| `ao_mips` | `1` | `0`, `1` | `1`: far samples from sub-sampled depth and colour mips. |
| `ao_backface_boost` | `1` | `0`, `1` | `1`: a back-face occluder's occlusion scaled by its slope again (CORTAO's backface boost: the most contrast). |
| `ao_samples` | `16` | `4` – `32` | Samples a pixel in the main pass, rounded to the nearest integer and clamped. |
| `ao_half` | `1` | `0`, `1` | `1`: half resolution — the main pass, the filter, the temporal smoothing and the blur on a half-size grid, the result brought back to render size in the composition. `0`: all at render size. |
| `ao_resolution_mode` | `0` | `0`, `2` | With `ao_half=1`: `0` half, `2` checkerboard (every other pixel, alternating, at half `ao_samples`, spread and filtered at render size). Read into the settings; DirectX 12 only, not used by the Vulkan path. |
| `ao_checker_gi_half` | `0` | `0`, `1` | The GI on half its pixels, the others taken from the history. Read; not used by the Vulkan path. |
| `ao_checker_fused_fill` | `1` | `0`, `1` | The checkerboard's fill done by the sparse filter, no pass of its own. Read; not used by the Vulkan path. |
| `ao_full_size_two_pass` | `1` | `0`, `1` | With the checkerboard and the unified filter: two passes at 2 and 6 pixels, not three at 2, 4 and 8. Read; not used by the Vulkan path. |
| `ao_cacao` | `1` | `0`, `1` | `1`: the edge-sensitive blur after the temporal smoothing. |
| `ao_cacao_passes` | `2` | `1` – `8` | How many of those passes. Clamped to `1` – `8`. |
| `ao_unified_filter` | `1` | `0`, `1` | `1`: the a-trous filter on the AO and the GI together (3 passes at 1, 2 and 4 pixels). `0`: the GI's a-trous filter and the CACAO blur instead. |
| `ao_emitter_cosine` | `1` | `0`, `1` | Each occluder's light scaled by how squarely it faces the pixel (1 to 0.5). |
| `ao_better_normals` | `1` | `0`, `1` | The prepass' normals by 2-pixel extrapolation. |
| `ao_gi_wide` | `1` | `0`, `1` | The spatial filter's GI also from 3 pairs 10 pixels out. |
| `ao_gi_falloff` | `1` | `0`, `1` | Each occluder's light falls off with the square of its distance over the reach. |
| `ao_blue_noise` | `1` | `0`, `1` | `1`: the main pass' noise from a 64x64 blue noise mask, stepped by the golden ratio a frame. Read; DirectX 12 only, not used by the Vulkan path. |
| `ao_edge_fill` | `1` | `0`, `1` | The GI made up for the samples that fell off the screen. |
| `ao_gi_atrous` | `1` | `0`, `1` | An a-trous filter on the GI with luma edge-stopping. |
| `ao_gi_interleave` | `1` | `0`, `1` | The GI on half the pixels a frame, the others the last result's. Read; DirectX 12 only, not used by the Vulkan path. |
| `ao_far_cheap` | `1` | `0`, `1` | Half the samples past twice the AO's fade distance. |
| `fx_local_exposure` | `0.5` | `0` – `1` | `0` off: each area's luma brought toward a mid grey — the shade lifted, the glare tamed, the contrast within each area kept. |
| `ao_fade_distance` | `100` | metres | The AO fades out from here to twice here; `0`: no fade. |

## `[debug]`

| Key | Default | Range | What it does |
| --- | --- | --- | --- |
| `enabled` | `0` | `0`, `1` | `1`: `vesta.log` describes the first upscales in full (and sets `log_dispatches`' default to `3`). `0`: the default is `0` unless `log_dispatches` says otherwise. |
| `indicator` | `0` | `0`, `1` | `1`: a small pink Vesta face in the top-left corner while Vesta SR upscales. Also read from `[vesta]`; `[debug]`'s value wins when both are present. |

## Read but not acted on yet

These keys are parsed into the configuration and are accepted without error, but the current
build does not use them:

- `compare` — the side-by-side comparison against the game's own upscaler.
- `log_passes` — per-pass GPU times.
- `frame_gen_amd` — AMD's frame generation instead of Vesta SR's.
- `fp16`, `ao_resolution_mode`, `ao_checker_gi_half`, `ao_checker_fused_fill`,
  `ao_full_size_two_pass`, `ao_blue_noise`, `ao_gi_interleave` — DirectX 12-only paths of the
  upscaler and Relight.

## Not read in this version

- `ao_contact` — the setting exists with its default (`2.0`, `0` – `4`) and Relight uses it, but
  no ini key is read for it yet.
- The `env_*` keys (the static-scene compensation), `menu_key`, `toggle_key`, `reload_key` and
  `compare_key` — the in-game menu, the keyboard toggles and the comparison key are not ported yet.

## Log

`vesta.log` is written next to the library and truncated at each load. Its first lines name the
build, the folder and the read configuration (`config: enabled …, sharpness …, frame_weight …,
ratios …`); `vesta.ini` read again logs `reload: vesta.ini`.
