param(
    [string]$TargetDir = $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path ([System.IO.Path]::GetTempPath()) "framebeam-target" }),
    [switch]$SkipTests,
    [switch]$Offline
)

$ErrorActionPreference = "Stop"
$ProjectRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
Push-Location $ProjectRoot

function Initialize-MsvcLibEnv {
    if ($env:LIB -and ($env:LIB -match 'ucrt')) { return }

    $libs = New-Object System.Collections.Generic.List[string]
    $msvcBases = @(
        "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\MSVC",
        "C:\Program Files\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC",
        "D:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\MSVC",
        "D:\Program Files\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC"
    )
    foreach ($base in $msvcBases) {
        if (-not (Test-Path -LiteralPath $base)) { continue }
        $vers = Get-ChildItem -LiteralPath $base -Directory | Sort-Object Name -Descending
        foreach ($v in $vers) {
            foreach ($rel in @("lib\x64", "lib\onecore\x64")) {
                $cand = Join-Path $v.FullName $rel
                if (Test-Path -LiteralPath (Join-Path $cand "msvcrt.lib")) {
                    $libs.Add($cand)
                    break
                }
            }
            if ($libs.Count -gt 0) { break }
        }
        if ($libs.Count -gt 0) { break }
    }

    $sdkBases = @(
        "C:\Program Files (x86)\Windows Kits\10",
        "D:\Windows Kits\10"
    )
    foreach ($sdk in $sdkBases) {
        $libRoot = Join-Path $sdk "Lib"
        if (-not (Test-Path -LiteralPath $libRoot)) { continue }
        $vers = Get-ChildItem -LiteralPath $libRoot -Directory | Sort-Object Name -Descending
        foreach ($v in $vers) {
            $ucrt = Join-Path $v.FullName "ucrt\x64"
            $um   = Join-Path $v.FullName "um\x64"
            if ((Test-Path -LiteralPath $ucrt) -and (Test-Path -LiteralPath $um)) {
                $libs.Add($ucrt)
                $libs.Add($um)
                $rcDir = Join-Path $sdk ("bin\" + $v.Name + "\x64")
                if (Test-Path -LiteralPath (Join-Path $rcDir "rc.exe")) {
                    $env:PATH = "$rcDir;$env:PATH"
                }
                break
            }
        }
        if ($libs.Count -ge 3) { break }
    }

    if ($libs.Count -ge 3) {
        $env:LIB = ($libs -join ";")
        Write-Host "[FrameBeam] Auto-configured LIB = $($env:LIB)" -ForegroundColor DarkCyan
    }
}

try {
    Initialize-MsvcLibEnv
    $env:CARGO_TARGET_DIR = $TargetDir
    Write-Host "[FrameBeam] CARGO_TARGET_DIR = $TargetDir" -ForegroundColor Cyan

    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
    $us = [string][char]0x1f
    $encodedFlags = New-Object System.Collections.Generic.List[string]
    if ($env:CARGO_ENCODED_RUSTFLAGS) {
        foreach ($tok in ($env:CARGO_ENCODED_RUSTFLAGS -split $us)) {
            if ($tok) { $encodedFlags.Add($tok) }
        }
    } elseif ($env:RUSTFLAGS) {
        foreach ($tok in ($env:RUSTFLAGS -split '\s+')) {
            if ($tok) { $encodedFlags.Add($tok) }
        }
    }
    $encodedFlags.Add("--remap-path-prefix=$ProjectRoot=.")
    $encodedFlags.Add("--remap-path-prefix=$cargoHome=~/.cargo")
    $encodedFlags.Add("--remap-path-prefix=$env:USERPROFILE=~")
    $env:CARGO_ENCODED_RUSTFLAGS = ($encodedFlags -join $us)

    function Invoke-Cargo([string[]]$CargoArgs) {
        $allArgs = New-Object System.Collections.Generic.List[string]
        foreach ($a in $CargoArgs) { $allArgs.Add($a) }
        if ($Offline) { $allArgs.Add("--offline") }
        & cargo @allArgs
        if ($LASTEXITCODE -ne 0) { throw "cargo $($CargoArgs -join ' ') failed with exit code $LASTEXITCODE" }
    }

    if (-not $SkipTests) {
        Write-Host "[FrameBeam] Running unit tests (cargo test)..." -ForegroundColor Cyan
        Invoke-Cargo @("test")
    }

    Write-Host "[FrameBeam] Building release player binary (framebeam)..." -ForegroundColor Cyan
    Invoke-Cargo @("build", "--release", "--bin", "framebeam")

    $playerSrc = Join-Path $TargetDir "release\framebeam.exe"
    if (-not (Test-Path -LiteralPath $playerSrc)) {
        throw "Built player binary not found: $playerSrc"
    }

    $env:FRAMEBEAM_PAYLOAD_PATH = $playerSrc
    Write-Host "[FrameBeam] Building self-contained release installer (framebeam-setup + embed-payload)..." -ForegroundColor Cyan
    Invoke-Cargo @("build", "--release", "--features", "embed-payload", "--bin", "framebeam-setup")

    $setupSrc = Join-Path $TargetDir "release\framebeam-setup.exe"
    if (-not (Test-Path -LiteralPath $setupSrc)) {
        throw "Built setup binary not found: $setupSrc"
    }

    $playerDst = Join-Path $ProjectRoot "帧光播放器.exe"
    $setupDst  = Join-Path $ProjectRoot "帧光播放器安装程序.exe"

    Copy-Item -LiteralPath $playerSrc -Destination $playerDst -Force
    Copy-Item -LiteralPath $setupSrc  -Destination $setupDst  -Force

    $pInfo = Get-Item -LiteralPath $playerDst
    $sInfo = Get-Item -LiteralPath $setupDst

    Write-Host ""
    Write-Host "================ Build Artifacts ================" -ForegroundColor Green
    Write-Host ("帧光播放器.exe         : {0,10:N0} bytes ({1:N1} KB)" -f $pInfo.Length, ($pInfo.Length / 1024.0))
    Write-Host ("帧光播放器安装程序.exe : {0,10:N0} bytes ({1:N1} KB)" -f $sInfo.Length, ($sInfo.Length / 1024.0))

    $smokePlayer = (& $playerDst --smoke | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { throw "Player --smoke failed ($LASTEXITCODE)" }
    $smokeSetup = (& $setupDst --smoke | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { throw "Setup --smoke failed ($LASTEXITCODE)" }
    Write-Host "Smoke [Player]: $smokePlayer" -ForegroundColor Gray
    Write-Host "Smoke [Setup] : $smokeSetup"  -ForegroundColor Gray
} finally {
    Pop-Location
}
