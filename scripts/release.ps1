# Makes a release of the unified PixelPerch + spark-ui + ScreenCapture bundle:
# bumps release-version.txt (YYYY.MM.DD.N), runs tests, builds release binaries,
# packages dist\spark.zip + dist\SHA256SUMS.txt, and optionally publishes to GitHub.
#
#   powershell -ExecutionPolicy Bypass -File scripts\release.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\release.ps1 -Version 2026.12.16.1 -Notes "What is new" -Publish
param(
    [ValidatePattern('^$|^\d{4}\.\d{1,2}\.\d{1,2}\.\d+$')][string]$Version = '',
    [string]$Notes = '',
    [string]$PayloadDir = '',
    [string]$Gh = 'gh',
    [switch]$Publish
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$spark = Join-Path $root 'spark'

if (Test-Path "$env:USERPROFILE\.cargo\bin") {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
} elseif (Test-Path 'E:\Rust\cargo\bin') {
    $env:RUSTUP_HOME = 'E:\Rust\rustup'; $env:CARGO_HOME = 'E:\Rust\cargo'
    $env:Path = "E:\Rust\cargo\bin;$env:Path"
    $env:TEMP = Join-Path $root '.tmp'; $env:TMP = $env:TEMP
}

function Step([string]$what, [scriptblock]$do) {
    Write-Host "== $what"
    & $do
    if ($LASTEXITCODE -ne 0) { throw "$what failed" }
}

function Resolve-NextVersion {
    $today = (Get-Date).ToString('yyyy.M.d')
    $tags = @(git tag --list "v$today.*")
    $max = 0
    foreach ($tag in $tags) {
        if ($tag -match "^v$([regex]::Escape($today))\.(\d+)$") {
            $n = [int]$Matches[1]
            if ($n -gt $max) { $max = $n }
        }
    }
    return "$today.$($max + 1)"
}

function Resolve-PayloadDir([string]$explicit) {
    $candidates = @()
    if ($explicit) { $candidates += $explicit }
    $candidates += (Join-Path $root 'app')
    $candidates += (Join-Path (Split-Path $root) 'spark233\dist\spark233-portable')
    foreach ($dir in $candidates) {
        if ($dir -and (Test-Path (Join-Path $dir 'Pane.Native.dll'))) {
            return $dir
        }
    }
    return ''
}

# A test feed must never end up in a release.
Remove-Item Env:PIXELPERCH_FEED -ErrorAction SilentlyContinue
Push-Location $root
try {
    if (-not $Version) {
        $Version = Resolve-NextVersion
        Write-Host "== Auto version: $Version"
    }
    $cargoVersion = ($Version.Split('.')[0..2]) -join '.'

    if ($Publish) {
        if (git status --porcelain) { throw 'There are changes that are not committed' }
        if (git tag --list "v$Version") { throw "v$Version is there already" }
        Step 'GitHub' { & $Gh auth status }
    }

    [IO.File]::WriteAllText((Join-Path $root 'release-version.txt'), "$Version`n")
    [IO.File]::WriteAllText((Join-Path $spark 'crates\spark-ui\release-version.txt'), "$Version`n")

    # Only the package's own version, the first in the file.
    $toml = [IO.File]::ReadAllText("$root\Cargo.toml")
    $new = ([regex]'(?m)^version = "[^"]*"').Replace($toml, "version = `"$cargoVersion`"", 1)
    if ($new -ne $toml) { [IO.File]::WriteAllText("$root\Cargo.toml", $new) }

    Step 'Tests (PixelPerch)' { cargo test --quiet }
    Step 'Build (PixelPerch)' { cargo build --release }

    Push-Location $spark
    try {
        Step 'Tests (spark)' { cargo test --workspace --locked --quiet }
        Step 'Build (spark)' { cargo build --release --workspace --locked }
    } finally { Pop-Location }

    $dist = Join-Path $root 'dist'
    $stage = Join-Path $dist 'spark'
    $zip = Join-Path $dist 'spark.zip'
    $sums = Join-Path $dist 'SHA256SUMS.txt'

    New-Item -ItemType Directory -Force $dist | Out-Null
    Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force (Join-Path $stage 'NativeCapture') | Out-Null

    Copy-Item 'target\release\pixelperch.exe' (Join-Path $stage 'pixelperch.exe') -Force
    Copy-Item (Join-Path $spark 'target\release\spark-ui.exe') (Join-Path $stage 'spark-ui.exe') -Force
    Copy-Item (Join-Path $spark 'target\release\ScreenCapture.exe') (Join-Path $stage 'NativeCapture\ScreenCapture.exe') -Force

    $payloads = Resolve-PayloadDir $PayloadDir
    if ($payloads) {
        Write-Host "== Copying native payloads from $payloads"
        foreach ($name in @('Pane.Native.dll', 'NativeOcr', 'DictionaryData')) {
            $src = Join-Path $payloads $name
            if (Test-Path $src) {
                Copy-Item -LiteralPath $src -Destination (Join-Path $stage $name) -Recurse -Force
            }
        }
    } elseif (Get-Command cl.exe -ErrorAction SilentlyContinue) {
        Step 'Build (Pane.Native.dll)' {
            & (Join-Path $PSScriptRoot 'build-pane-native.ps1') -OutDir $stage
        }
    } else {
        Write-Warning 'Pane.Native.dll not found and cl.exe not in PATH; pass -PayloadDir or run from x64 Developer shell.'
    }

    if (Test-Path $zip) { Remove-Item -Force $zip }
    Compress-Archive -Path $stage -DestinationPath $zip -Force
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText($sums, "$hash  spark.zip`n")
    Remove-Item -Recurse -Force $stage
    Write-Host "Ready: $zip ($hash)"

    if (-not $Publish) { return }
    if (git status --porcelain) {
        Step 'Commit' {
            git commit -q -m "chore: release $Version" -- `
                release-version.txt `
                spark/crates/spark-ui/release-version.txt `
                Cargo.toml `
                Cargo.lock
        }
    }
    Step 'Tag' { git tag "v$Version" }
    Step 'Push' { git push origin HEAD "v$Version" }
    $text = Join-Path $dist 'notes.md'
    [IO.File]::WriteAllText($text, $(if ($Notes) { $Notes } else { "PixelPerch $Version" }))
    Step 'Release' { & $Gh release create "v$Version" $zip $sums --title "PixelPerch $Version" --notes-file $text --latest }
} finally { Pop-Location }
