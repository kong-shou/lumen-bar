param(
    [switch]$SkipBuild,
    [string]$IsccPath = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Push-Location $RepoRoot

try {
    # 1. Read version from Cargo.toml
    $cargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw -Encoding UTF8
    $verMatch = [regex]::Match($cargoToml, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $verMatch.Success) {
        throw "Could not parse package version from Cargo.toml"
    }
    $version = $verMatch.Groups[1].Value
    Write-Host "[LumenBar Installer] Version: $version" -ForegroundColor Cyan

    # 2. Build Release binary unless -SkipBuild is passed
    $releaseExe = Join-Path $RepoRoot "target\release\lumen-bar.exe"
    if (-not $SkipBuild) {
        Write-Host "[LumenBar Installer] Building release binary..." -ForegroundColor Cyan
        cargo build --release --locked
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release --locked failed with exit code $LASTEXITCODE"
        }
    }
    if (-not (Test-Path $releaseExe)) {
        throw "Release binary not found at $releaseExe. Re-run without -SkipBuild."
    }

    # 3. Locate Inno Setup Compiler (ISCC.exe)
    if ([string]::IsNullOrWhiteSpace($IsccPath)) {
        $cmd = Get-Command iscc -ErrorAction SilentlyContinue
        if ($cmd) {
            $IsccPath = $cmd.Source
        } else {
            $candidates = @(
                "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
                "C:\Program Files\Inno Setup 6\ISCC.exe",
                (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
            )
            $IsccPath = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
        }
    }
    if ([string]::IsNullOrWhiteSpace($IsccPath) -or -not (Test-Path $IsccPath)) {
        throw "Inno Setup 6 (ISCC.exe) not found. Install Inno Setup 6 or pass -IsccPath."
    }
    Write-Host "[LumenBar Installer] Using ISCC: $IsccPath" -ForegroundColor Cyan

    # 4. Compile installer
    $distDir = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null

    $issFile = Join-Path $RepoRoot "installer\lumen-bar.iss"
    & $IsccPath "/DMyAppVersion=$version" $issFile
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }

    # 5. Generate SHA-256 checksum
    $installerName = "LumenBar-Setup-$version-x64.exe"
    $installerPath = Join-Path $distDir $installerName
    if (-not (Test-Path $installerPath)) {
        throw "Expected installer output not found: $installerPath"
    }
    $hash = (Get-FileHash -Algorithm SHA256 $installerPath).Hash.ToLowerInvariant()
    $shaPath = "$installerPath.sha256"
    "$hash  $installerName" | Out-File -FilePath $shaPath -Encoding ascii -NoNewline

    $sizeMb = [math]::Round((Get-Item $installerPath).Length / 1MB, 2)
    Write-Host "[LumenBar Installer] Built: $installerPath ($sizeMb MB)" -ForegroundColor Green
    Write-Host "[LumenBar Installer] SHA256: $hash" -ForegroundColor Green
}
finally {
    Pop-Location
}
