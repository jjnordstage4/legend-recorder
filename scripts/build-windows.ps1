$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $Root
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$Version = $null
$InPackage = $false
foreach ($Line in Get-Content (Join-Path $Root "Cargo.toml")) {
    if ($Line -match '^\[workspace\.package\]') {
        $InPackage = $true
        continue
    }
    if ($InPackage -and $Line -match '^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
        break
    }
}
if (-not $Version) {
    throw "Could not read the workspace version from Cargo.toml"
}

$Name = "Legend-Recorder-$Version-windows-x86_64"
$StageRoot = Join-Path $Root "dist\windows"
$Stage = Join-Path $StageRoot $Name
$Dist = Join-Path $Root "dist"

cargo build --manifest-path (Join-Path $Root "Cargo.toml") --release `
    -p legend-desktop -p legend-cli
if ($LASTEXITCODE -ne 0) {
    throw "cargo build failed with exit code $LASTEXITCODE"
}

if (Test-Path $Stage) {
    Remove-Item -Recurse -Force $Stage
}
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

Copy-Item (Join-Path $Root "target\release\legend-desktop.exe") `
    (Join-Path $Stage "Legend-Recorder.exe")
Copy-Item (Join-Path $Root "target\release\legend-cli.exe") `
    (Join-Path $Stage "legend-cli.exe")
Copy-Item (Join-Path $Root "README.md") (Join-Path $Stage "README.md")
Copy-Item (Join-Path $Root "packaging\windows\README.md") `
    (Join-Path $Stage "README-Windows.md")

$StandaloneExe = Join-Path $Dist "$Name.exe"
if (Test-Path $StandaloneExe) {
    Remove-Item -Force $StandaloneExe
}
Copy-Item (Join-Path $Root "target\release\legend-desktop.exe") $StandaloneExe

$Zip = Join-Path $Dist "$Name.zip"
if (Test-Path $Zip) {
    Remove-Item -Force $Zip
}
Compress-Archive -Path (Join-Path $Stage "*") -DestinationPath $Zip `
    -CompressionLevel Optimal

function Write-Checksum([string]$Path) {
    $Hash = (Get-FileHash $Path -Algorithm SHA256).Hash.ToLower()
    $Leaf = Split-Path -Leaf $Path
    [System.IO.File]::WriteAllText(
        "$Path.sha256",
        "$Hash  $Leaf`n",
        [System.Text.Encoding]::ASCII)
}

Write-Checksum $StandaloneExe
Write-Checksum $Zip

Write-Host "Built $StandaloneExe"
Write-Host "Built $Zip"
Get-ChildItem $Dist -Filter "$Name*" | Select-Object Name, Length