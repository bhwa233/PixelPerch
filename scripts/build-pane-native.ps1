# Builds Pane.Native.dll from spark\native\Pane.Native using MSVC x64 cl.exe.
# Run from an x64 Visual Studio Developer shell (or ilammy/msvc-dev-cmd in CI).
param(
    [string]$OutDir = (Join-Path (Split-Path $PSScriptRoot) 'dist\native')
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$source = Join-Path $root 'spark\native\Pane.Native'
$build = Join-Path $root '.tmp\pane-native-build'

New-Item -ItemType Directory -Force -Path $OutDir, $build | Out-Null

$sources = @(Get-ChildItem -LiteralPath $source -File -Filter '*.cpp' | Sort-Object Name | ForEach-Object { $_.FullName })
if ($sources.Count -eq 0) { throw "No C++ sources found in $source" }

$libs = @(
    'user32.lib', 'gdi32.lib', 'windowscodecs.lib', 'powrprof.lib', 'propsys.lib',
    'advapi32.lib', 'urlmon.lib', 'shell32.lib', 'shlwapi.lib', 'ole32.lib',
    'oleaut32.lib', 'uiautomationcore.lib', 'uuid.lib', 'dwrite.lib', 'iphlpapi.lib'
)
$flags = @('/nologo', '/utf-8', '/std:c++17', '/EHsc', '/MT', '/W4', '/WX', '/LD')
$link = @('/link', '/PDBALTPATH:%_PDB%', "/OUT:$build\Pane.Native.dll", "/IMPLIB:$build\Pane.Native.lib")

& cl.exe @flags @sources "/Fo$build\" @link @libs
if ($LASTEXITCODE -ne 0) {
    throw 'Pane.Native build failed. Run from an x64 Visual Studio Developer shell.'
}

Copy-Item -LiteralPath (Join-Path $build 'Pane.Native.dll') -Destination (Join-Path $OutDir 'Pane.Native.dll') -Force
Write-Host "Built: $(Join-Path $OutDir 'Pane.Native.dll')"
