param(
    [string]$Version = "0.1.0",
    [switch]$SkipBuild
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$name = "TinyType-$Version-windows-x64-portable"
$releaseDir = Join-Path $root "release"
$stage = Join-Path $releaseDir $name
$exe = Join-Path $root "target\release\tinytype.exe"

if (-not $SkipBuild) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
    Push-Location $root
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release завершилась с ошибкой" }
    } finally {
        Pop-Location
    }
}
if (-not (Test-Path $exe)) { throw "Не найден $exe" }

if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path (Join-Path $stage "models") -Force | Out-Null
Copy-Item $exe (Join-Path $stage "tinytype.exe")

$models = "en-ru-uk.tzf", "silero_vad.onnx", "tinylid.bin"
foreach ($m in $models) {
    $src = Join-Path $root "models\$m"
    if (-not (Test-Path $src)) { throw "Не найдена модель: $src" }
    Copy-Item $src (Join-Path $stage "models\$m")
}

Copy-Item (Join-Path $root "LICENSE") (Join-Path $stage "LICENSE.txt")

$utf8 = New-Object System.Text.UTF8Encoding($false)
$readme = [IO.File]::ReadAllText((Join-Path $root "README.md"), [Text.Encoding]::UTF8)
$readme = [regex]::Replace($readme, '(?ms)^## Сборка.*?(?=^## )', '')
$readme = $readme -replace '(?m)^# TinyType', 'TinyType'
[IO.File]::WriteAllText((Join-Path $stage "README.txt"), $readme, $utf8)

$zip = Join-Path $releaseDir "$name.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal

$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
$sums = Join-Path $releaseDir "SHA256SUMS.txt"
[IO.File]::WriteAllText($sums, "$hash  $name.zip`n", $utf8)

Write-Host "Архив: $zip"
Write-Host "SHA256: $hash"
