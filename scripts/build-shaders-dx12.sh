#!/bin/sh
# Compiles the D3D12 shaders (DXIL) into src/shaders_dxil/*.dxil — the same variants the Vulkan
# SPIR-V blobs (src/shaders/*.spv) are made from, plus the ones only DirectX 12 uses (SM 6.2
# native 16-bit types, the 1x fused-motion variants, the frame generation and the overlay).
# Needs dxc with DXIL support (DirectXShaderCompiler, Windows SDK or linux_dxc) in $DXC.
set -eu
DXC=${DXC:-dxc}
cd "$(dirname "$0")/.."
OUT=src/shaders_dxil
mkdir -p "$OUT"

cs60() { # name file [defines...]
  n=$1 f=$2; shift 2
  "$DXC" -nologo -T cs_6_0 -E main -O3 "$@" -Fo "$OUT/$n.dxil" "shaders/$f"
}
cs62() { # name file [defines...]  (native 16-bit types)
  n=$1 f=$2; shift 2
  "$DXC" -nologo -T cs_6_2 -enable-16bit-types -E main -O3 "$@" -Fo "$OUT/$n.dxil" "shaders/$f"
}

for s in convert motion upscale sharpen aoprep aofilter aotemporal aocompose aolut aocacao aocurve aoatrous aolocal aorecon fg_field fg_splat fg_warp; do
  cs60 "$s" "$s.hlsl"
done
cs60 fg_splat_motion fg_splat.hlsl -D FG_SPLAT_MOTION=1
cs60 aomain16 aomain.hlsl -D AO_WG=16
cs60 aomipall aomipall.hlsl
cs60 aocacao2 aocacao.hlsl -D CACAO_FUSED=1
cs62 aomain16h aomain.hlsl -D AO_HALF=1 -D AO_WG=16

cs62 upscale16 upscale.hlsl -D VESTA_FP16=1
cs62 sharpen16 sharpen.hlsl -D VESTA_FP16=1
cs60 upscale_as upscale.hlsl -D ANTI_SHIMMER=1
cs62 upscale16_as upscale.hlsl -D VESTA_FP16=1 -D ANTI_SHIMMER=1
cs60 upscale_fm upscale.hlsl -D FUSED_MOTION=1
cs60 upscale_as_fm upscale.hlsl -D FUSED_MOTION=1 -D ANTI_SHIMMER=1
cs62 upscale16_fm upscale.hlsl -D VESTA_FP16=1 -D FUSED_MOTION=1
cs62 upscale16_as_fm upscale.hlsl -D VESTA_FP16=1 -D FUSED_MOTION=1 -D ANTI_SHIMMER=1

"$DXC" -nologo -T vs_6_0 -E vs -O3 -Fo "$OUT/ov_vs.dxil" shaders/overlay.hlsl
"$DXC" -nologo -T ps_6_0 -E ps -O3 -Fo "$OUT/ov_ps.dxil" shaders/overlay.hlsl

ls "$OUT" | wc -l
