# Installs Vesta SR into a folder: a game's (next to its FidelityFX DLL) or a game that loads it optionally.
#   install.ps1 -Dir <folder> [-Build <folder>] [-Name amd_fidelityfx_dx12.dll | amd_fidelityfx_loader_dx12.dll | amd_fidelityfx_vk.dll]
# For each of amd_fidelityfx_dx12.dll (FidelityFX SDK 1.1, FSR 3.1), amd_fidelityfx_loader_dx12.dll (SDK 2.x),
# amd_fidelityfx_vk.dll (FSR 3.1 on Vulkan) and amd_fidelityfx_upscaler_dx12.dll where the folder has neither of the
# first two (an SDK 2.x game with the loader built into its executable) found in the folder, AMD's file is backed up
# to <folder>\vesta-backup\ (with its SHA-256), copied to <name>.orig.dll (what Vesta SR hands frame generation and
# the FSR toggle to) and replaced by Vesta SR - the same DLL serves D3D12 and Vulkan. With none of them there, Vesta
# SR goes in as -Name alone (a game that loads it optionally). vesta.ini goes next to it (kept if already there). Run
# it again after a rebuild: the backups and the originals' copies are left as they are.
param(
    [Parameter(Mandatory = $true)][string]$Dir,
    [string]$Build = "",
    [string]$Name = "amd_fidelityfx_vk.dll"
)
$ErrorActionPreference = "Stop"
# (Windows PowerShell 5.1 leaves $PSScriptRoot empty in the param block's defaults)
if (-not $Build) { $Build = Join-Path $PSScriptRoot "..\target\release" }
$dll = Join-Path $Build "amd_fidelityfx_vk.dll"
if (-not (Test-Path $dll)) { throw "build Vesta SR first (cargo build --release): $dll" }
if (-not (Test-Path $Dir)) { throw "not found: $Dir" }
$backup = Join-Path $Dir "vesta-backup"
$shipped = Join-Path $PSScriptRoot "..\vesta.ini.example"
if (-not (Test-Path $shipped)) { throw "vesta.ini.example not found: $shipped" }
$names = @("amd_fidelityfx_dx12.dll", "amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_vk.dll") | Where-Object { Test-Path (Join-Path $Dir $_) }
if (-not ($names -match "_dx12\.dll$") -and (Test-Path (Join-Path $Dir "amd_fidelityfx_upscaler_dx12.dll"))) {
    $names = @($names) + "amd_fidelityfx_upscaler_dx12.dll"  # (the game loads the upscaler itself)
}
if (-not $names) { $names = @($Name); Write-Host "no FidelityFX DLL in $Dir`: Vesta SR alone as $Name" }
foreach ($n in $names) {
    $target = Join-Path $Dir $n
    $orig = Join-Path $Dir ([IO.Path]::GetFileNameWithoutExtension($n) + ".orig.dll")
    # (Vesta SR there already, installed alone - an update: nothing of AMD's to keep)
    $vesta = (Test-Path $target) -and (Get-Item $target).Length -lt 64MB -and (Select-String -Path $target -Pattern 'Vesta SR \d+\.\d+\.\d+' -Quiet)
    if ((Test-Path $target) -and -not (Test-Path $orig) -and -not $vesta) {
        # the first install: AMD's file, before anything replaces it
        $sig = Get-AuthenticodeSignature $target
        if ($sig.Status -ne "Valid" -or $sig.SignerCertificate.Subject -notmatch "Advanced Micro Devices") {
            throw "$target is not AMD's (not signed by Advanced Micro Devices): restore the game's file first"
        }
        New-Item -ItemType Directory -Force $backup | Out-Null
        Copy-Item $target (Join-Path $backup $n)
        (Get-FileHash $target).Hash | Set-Content -Encoding ascii (Join-Path $backup "$n.sha256")
        Copy-Item $target $orig
        Write-Host "backed up $n to $backup, AMD's copy as $orig"
    }
    # (a copy beside the target, then a rename over it: never a half-written library)
    $tmp = "$target.vesta-new.$PID"
    try {
        Copy-Item $dll $tmp -Force
        Move-Item $tmp $target -Force
    } catch {
        if (Test-Path $tmp) { Remove-Item $tmp -Force }
        throw
    }
    Write-Host "installed Vesta SR as $target"
}
$ini = Join-Path $Dir "vesta.ini"
$version = ((Get-Content $shipped) -match '^\s*version\s*=' | Select-Object -First 1) -replace '^\s*version\s*=\s*', ''
if (-not $version) { throw "vesta.ini.example has no version= line: $shipped" }
if (-not (Test-Path $ini)) { Copy-Item $shipped $ini }
else {
    # (an ini kept from an earlier install: the defaults that changed since its version move to the new ones, a value
    # set by hand kept - each migration step belongs here, for an ini older than the version that changed it. 0.1.0
    # is the first version: there is none yet)
    $lines = @(Get-Content $ini)
    $had = [string]($lines -match '^\s*version\s*=' | Select-Object -First 1)
    $had = ($had -replace '^\s*version\s*=\s*', '').Trim()
    # (the version the settings are now for: the next update migrates from it)
    if ($lines -match '^\s*version\s*=') { $lines = $lines -replace '^\s*version\s*=.*$', "version=$version" }
    else { $lines = $lines -replace '^\s*\[vesta\]\s*$', "[vesta]`r`nversion=$version" }
    $lines | Set-Content $ini -Encoding ascii
}
Write-Host "settings: $ini; log: $(Join-Path $Dir 'vesta.log')"
