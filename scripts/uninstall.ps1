# Removes Vesta SR from a folder install.ps1 installed it into: the game's files back from <folder>\vesta-backup\
# (after a hash check) - AMD's, and Intel's libxess.dll - Vesta SR's own files removed.
#   uninstall.ps1 -Dir <folder>
param([Parameter(Mandatory = $true)][string]$Dir)
$ErrorActionPreference = "Stop"
if (-not (Test-Path $Dir)) { throw "not found: $Dir" }
$backup = Join-Path $Dir "vesta-backup"
foreach ($n in "amd_fidelityfx_dx12.dll", "amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_vk.dll", "amd_fidelityfx_upscaler_dx12.dll", "libxess.dll") {
    $target = Join-Path $Dir $n
    $saved = Join-Path $backup $n
    $orig = Join-Path $Dir ([IO.Path]::GetFileNameWithoutExtension($n) + $(if ($n -eq "libxess.dll") { "_orig.dll" } else { ".orig.dll" }))
    if (Test-Path $saved) {
        $want = (Get-Content "$saved.sha256").Trim()
        if ((Get-FileHash $saved).Hash -ne $want) { throw "the backup of $n does not match its hash: verify the game's files in its launcher instead" }
        # (a copy beside the target, then a rename over it: never a half-written library)
        $tmp = "$target.vesta-new.$PID"
        try {
            Copy-Item $saved $tmp -Force
            Move-Item $tmp $target -Force
        } catch {
            if (Test-Path $tmp) { Remove-Item $tmp -Force }
            throw
        }
        if (Test-Path $orig) { Remove-Item $orig }
        Write-Host "restored the game's $n"
    } elseif ((Test-Path $target) -and (Get-AuthenticodeSignature $target).Status -ne "Valid") {
        if (Test-Path $orig) {
            # (no backup: the game's copy)
            Move-Item $orig $target -Force
            Write-Host "restored the game's $n from its copy"
        } else {
            # (installed alone - no game file was there: Vesta SR's, unsigned)
            Remove-Item $target
            Write-Host "removed Vesta SR's $n"
        }
    }
}
foreach ($f in "vesta.ini", "vesta.log") {
    $p = Join-Path $Dir $f
    if (Test-Path $p) { Remove-Item $p }
}
Write-Host "done (the backups, if any, stay in $backup)"
