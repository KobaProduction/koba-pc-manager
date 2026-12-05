param(
    [ValidateSet('x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc')]
    [string]$Target = 'x86_64-pc-windows-msvc',
    [string]$Makensis
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $IsWindows) { throw 'The Windows package requires Windows.' }
$root = Split-Path $PSScriptRoot

if (-not $Makensis) {
    $application = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($application) { $Makensis = $application.Source }
    else { $Makensis = Join-Path $root '.tools/nsis/extracted/makensis.exe' }
}
$Makensis = (Resolve-Path -LiteralPath $Makensis).Path
$architecture = $Target.Split('-')[0]
$toolchain = '+1.95.0-x86_64-pc-windows-msvc'
$targetDir = Join-Path $root 'target'
$stage = Join-Path $targetDir "installer/$architecture"
$stageBin = Join-Path $stage 'bin'
$distribution = Join-Path $root 'dist'

Push-Location $root
try {
    $identityOutput = & python (Join-Path $PSScriptRoot 'git-version.py') --source $root
    if ($LASTEXITCODE -ne 0) { throw 'Git version resolution failed.' }
    $identity = ($identityOutput | ConvertFrom-Json).identity
    & cargo $toolchain build --locked --workspace --release --target $Target --target-dir $targetDir
    if ($LASTEXITCODE -ne 0) { throw 'Rust release build failed.' }
    $hostTarget = (& rustc $toolchain -vV | Select-String '^host: ').Line.Substring(6)
    if ($hostTarget -ne $Target) {
        & cargo $toolchain build --locked -p koba-maintenance --release --target $hostTarget --target-dir $targetDir
        if ($LASTEXITCODE -ne 0) { throw 'Building the host payload verifier failed.' }
    }

    New-Item -ItemType Directory -Force $stageBin, $distribution | Out-Null
    $cargoMetadata = Join-Path $stage 'cargo-metadata.json'
    & cargo $toolchain metadata --locked --format-version 1 --filter-platform $Target | Set-Content -LiteralPath $cargoMetadata -Encoding utf8NoBOM
    if ($LASTEXITCODE -ne 0) { throw 'Cargo dependency resolution failed.' }
    & python (Join-Path $PSScriptRoot 'package-rust-notices.py') $cargoMetadata (Join-Path $stage 'third-party-notices.txt')
    if ($LASTEXITCODE -ne 0) { throw 'Packaging the dependency notices failed.' }
    $build = Join-Path $targetDir "$Target/release"
    $fileMap = [ordered]@{
        'Koba PC Manager Maintenance.exe' = Join-Path $build 'koba-maintenance.exe'
        'app-icon.ico' = Join-Path $root 'assets/app-icon.ico'
        'koba-core.exe' = Join-Path $build 'koba-core.exe'
        'koba-manager.exe' = Join-Path $build 'koba-manager.exe'
        'koba-session.exe' = Join-Path $build 'koba-session.exe'
        'koba-tray.exe' = Join-Path $build 'koba-tray.exe'
    }
    foreach ($entry in $fileMap.GetEnumerator()) {
        Copy-Item -LiteralPath $entry.Value -Destination (Join-Path $stageBin $entry.Key) -Force
    }
    $name = "KobaPCManager-$($identity.version)-$architecture$($identity.packageSuffix)"
    $metadata = $identity | Select-Object *
    $metadata | Add-Member -NotePropertyMembers @{packageName = $name; installerName = $name; runtime = 'rust'}
    $metadata | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $stageBin 'build-identity.json') -Encoding utf8NoBOM
    $inventory = @(
        foreach ($file in @($fileMap.Keys) + 'build-identity.json') {
            $item = Get-Item -LiteralPath (Join-Path $stageBin $file)
            [ordered]@{
                name = $item.Name
                size = $item.Length
                sha256 = (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        }
    )
    ConvertTo-Json -InputObject $inventory -Compress | Set-Content -LiteralPath (Join-Path $stageBin 'payload.json') -Encoding utf8NoBOM
    & (Join-Path $targetDir "$hostTarget/release/koba-maintenance.exe") --verify-payload $stageBin
    if ($LASTEXITCODE -ne 0) { throw 'The native installer payload failed validation.' }

    $temporary = Join-Path $stage "$name.exe"
    $script = Join-Path $root 'packaging/windows/koba-pc-manager.nsi'
    & $Makensis /INPUTCHARSET UTF8 "/DSOURCE=$root" "/DSTAGE=$stage" "/DVERSION=$($identity.version)" "/DSETUP_OUTPUT=$temporary" $script
    if ($LASTEXITCODE -ne 0) { throw 'NSIS packaging failed.' }
    $destination = Join-Path $distribution "$name.exe"
    Move-Item -LiteralPath $temporary -Destination $destination -Force
    $metadata | Add-Member -NotePropertyName artifactSha256 -NotePropertyValue (Get-FileHash -LiteralPath $destination).Hash.ToLowerInvariant()
    $metadata | ConvertTo-Json -Compress | Set-Content -LiteralPath "$destination.identity.json" -Encoding utf8NoBOM
    Write-Output $destination
}
finally { Pop-Location }
