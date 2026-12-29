# Test the same file rules without touching the running app or registration.
param([Parameter(Mandatory)][string]$Version, [string]$Compiler = 'ISCC.exe')
$ErrorActionPreference = 'Stop'
$dist = Join-Path (Split-Path $PSScriptRoot) 'dist'
if ($Version -notmatch '^\d{4}\.\d{1,2}\.\d{1,2}\.\d+$') { throw 'Invalid release version' }
$test = Join-Path $dist ('test-' + [guid]::NewGuid().ToString('N'))
$target = Join-Path $test 'Test install'
New-Item -ItemType Directory -Force "$target\data" | Out-Null
& $Compiler /Q "/DVersion=$Version" /DSmoke "/O$test" "$PSScriptRoot\PixelPerch.iss"
if ($LASTEXITCODE) { throw 'Test setup compilation failed' }
Set-Content "$target\data\config.toml" 'preserve'
Set-Content "$target\pixelperch.exe" 'previous'
# Block creation of the final component's directory after the host was replaced.
Set-Content "$target\NativeCapture" 'obstruction'
foreach ($failure in 1,0) {
    $process = Start-Process "$test\spark-Setup.exe" -WindowStyle Hidden -Wait -PassThru -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /UPDATE=1 /LANG=chinesesimplified /DIR=""$target"" /LOG=""$test\$failure.log"""
    if ((Get-Content "$target\data\config.toml") -ne 'preserve') { throw 'User config changed' }
    if ($failure) {
        Rename-Item -LiteralPath "$target\NativeCapture" -NewName 'obstruction.txt'
        if (!$process.ExitCode -or (Get-Content "$target\pixelperch.exe" -Raw).Trim() -ne 'previous') { throw 'Rollback failed' }
    } else {
        if ($process.ExitCode) { throw "Upgrade failed: $($process.ExitCode)" }
        if (Test-Path "$target\pixelperch.exe") { throw 'Legacy executable left behind' }
        foreach ($item in 'spark.exe','spark-ui.exe','Pane.Native.dll','NativeCapture\ScreenCapture.exe') {
            if ((Get-FileHash "$target\$item").Hash -ne (Get-FileHash "$dist\spark\$item").Hash) { throw "Incorrect file: $item" }
        }
    }
}
& $Compiler /Q "/DVersion=$Version" "$PSScriptRoot\PixelPerch.iss"
if ($LASTEXITCODE) { throw 'Setup compilation failed' }
$hash = (Get-FileHash "$dist\spark-Setup.exe").Hash.ToLowerInvariant()
[IO.File]::WriteAllText("$dist\SHA256SUMS.txt", "$hash  spark-Setup.exe" + [Environment]::NewLine)
