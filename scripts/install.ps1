# Builds release binaries for PixelPerch + spark-ui + ScreenCapture and installs
# them into this project's `app` folder. Existing settings and data stay intact.
param(
    [string]$NativePayloadRoot = ''
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:TEMP = Join-Path $root '.tmp'; $env:TMP = $env:TEMP
# The owner's Rust; elsewhere the usual one is used.
if (Test-Path 'E:\Rust\cargo\bin') {
    $env:RUSTUP_HOME = 'E:\Rust\rustup'; $env:CARGO_HOME = 'E:\Rust\cargo'
    $env:Path = "E:\Rust\cargo\bin;$env:Path"
} elseif (Test-Path "$env:USERPROFILE\.cargo\bin") {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}
New-Item -ItemType Directory -Force $env:TEMP | Out-Null

# 1. Build PixelPerch (root native D2D/Composition host)
Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "pixelperch cargo build failed" }
} finally { Pop-Location }

# 2. Build spark/ sub-workspace (spark-ui.exe + ScreenCapture.exe)
$sparkRoot = Join-Path $root 'spark'
Push-Location $sparkRoot
try {
    cargo build --workspace --release --locked
    if ($LASTEXITCODE -ne 0) { throw "spark workspace cargo build failed" }
} finally { Pop-Location }

# 3. Stage companion binaries into app\ before starting pixelperch.exe
$appDir = Join-Path $root 'app'
$captureDir = Join-Path $appDir 'NativeCapture'
New-Item -ItemType Directory -Force $appDir, $captureDir | Out-Null

# Stop any lingering companion so its exe can be replaced cleanly.
Get-Process -Name 'spark-ui' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

Copy-Item (Join-Path $sparkRoot 'target\release\spark-ui.exe') (Join-Path $appDir 'spark-ui.exe') -Force
Copy-Item (Join-Path $sparkRoot 'target\release\ScreenCapture.exe') (Join-Path $captureDir 'ScreenCapture.exe') -Force

# Optional native payloads (Pane.Native.dll, NativeOcr/, DictionaryData/).
if (-not $NativePayloadRoot) {
    $fallback = 'D:\code\spark233\dist\spark233-portable'
    if (Test-Path $fallback) { $NativePayloadRoot = $fallback }
}
if ($NativePayloadRoot -and (Test-Path $NativePayloadRoot)) {
    $dll = Join-Path $NativePayloadRoot 'Pane.Native.dll'
    if (Test-Path $dll) {
        Copy-Item $dll (Join-Path $appDir 'Pane.Native.dll') -Force
    }
    foreach ($dirName in @('NativeOcr', 'DictionaryData')) {
        $srcDir = Join-Path $NativePayloadRoot $dirName
        $dstDir = Join-Path $appDir $dirName
        if ((Test-Path $srcDir) -and -not (Test-Path $dstDir)) {
            Copy-Item $srcDir $dstDir -Recurse -Force
        }
    }
}

# 4. Install and start PixelPerch (which spawns spark-ui.exe in managed mode)
$setup = Start-Process (Join-Path $root 'target\release\pixelperch.exe') -ArgumentList '--install-to', "`"$appDir`"" -PassThru -Wait:$false
if (-not $setup.WaitForExit(60000) -or $setup.ExitCode -ne 0) { throw "installing failed" }
Write-Host "Installed PixelPerch + spark-ui + ScreenCapture to $appDir"
