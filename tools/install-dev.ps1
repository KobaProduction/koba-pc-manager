param([string]$Installer, [switch]$OpenManager)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $IsWindows) { throw 'Installed development updates require Windows.' }
$projectRoot = Split-Path $PSScriptRoot
$readIdentity = Join-Path $PSScriptRoot 'read-build-identity.ps1'
if (-not $Installer) {
    $staged = & $readIdentity
    $Installer = Join-Path $projectRoot "dist/$($staged.packageName).exe"
}
$Installer = (Resolve-Path -LiteralPath $Installer).Path
$identity = & $readIdentity -Artifact $Installer
if ((Get-FileHash -LiteralPath $Installer).Hash -ne $identity.artifactSha256) {
    throw 'The installer digest does not match its build metadata.'
}
Write-Host "Updating installed Koba PC Manager to $($identity.displayVersion) [$($identity.build)]. Windows may request administrator consent."
# Elevate the installer itself, never a PowerShell helper or the GUI.
$setup = Start-Process -FilePath $Installer -ArgumentList '/S' -Verb RunAs -PassThru
$deadline = [Threading.CancellationTokenSource]::new([TimeSpan]::FromMinutes(2))
try { $null = $setup.WaitForExitAsync($deadline.Token).GetAwaiter().GetResult() }
finally { $deadline.Dispose() }
if ($setup.ExitCode -ne 0) { throw "Installer failed with exit code $($setup.ExitCode)." }
$installedBin = Join-Path $env:ProgramW6432 'Koba Production/Redmibook Manager/bin'
$probePath = Join-Path ([IO.Path]::GetTempPath()) "Redmibook-dev-$([guid]::NewGuid().ToString('N')).json"
try {
    Write-Host 'Checking installed session/core compatibility...'
    $outputArgument = '"' + $probePath + '"'
    $probe = Start-Process -FilePath (Join-Path $installedBin 'koba-session.exe') -ArgumentList @('--probe-installed', $outputArgument) -WindowStyle Hidden -PassThru
    $deadline = [Threading.CancellationTokenSource]::new([TimeSpan]::FromSeconds(15))
    try { $null = $probe.WaitForExitAsync($deadline.Token).GetAwaiter().GetResult() }
    finally { $deadline.Dispose() }
    if ($probe.ExitCode -ne 0) { throw "Installed session probe failed: $($probe.ExitCode)." }
    $health = Get-Content -LiteralPath $probePath -Raw | ConvertFrom-Json
    if (-not $health.compatible -or $health.sessionVersion -ne $identity.version -or
        $health.build -ne $identity.build -or $health.sessionBuild -ne $identity.build) {
        throw "Installed components are unavailable or incompatible: $($health | ConvertTo-Json -Compress)"
    }
    Write-Host "Installed $($health.sessionVersion); session/core compatible."
    if ($OpenManager) {
        Start-Process -FilePath (Join-Path $installedBin 'koba-manager.exe') -WindowStyle Normal
    }
}
finally { Remove-Item -LiteralPath $probePath -ErrorAction SilentlyContinue }
