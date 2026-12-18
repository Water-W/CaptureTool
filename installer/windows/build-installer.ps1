param(
    [string]$Version = "",
    [switch]$SkipBuild,
    [switch]$RequireInstaller
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Push-Location $RepoRoot
try {
    if (-not $Version) {
        $cargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
        if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
            $Version = $Matches[1]
        } else {
            $Version = "0.1.0"
        }
    }
    $Version = $Version.TrimStart("v")

    if (-not $SkipBuild) {
        Write-Host "Building capturetool (release)..."
        cargo build --release -p capturetool
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }

    $ExePath = Join-Path $RepoRoot "target\release\capturetool.exe"
    if (-not (Test-Path $ExePath)) {
        throw "Release binary not found: $ExePath"
    }

    $DistDir = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    # 1. Portable ZIP package
    $StageDir = Join-Path $DistDir "portable-stage"
    if (Test-Path $StageDir) {
        Remove-Item -Recurse -Force $StageDir
    }
    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null
    Copy-Item $ExePath (Join-Path $StageDir "capturetool.exe")
    Copy-Item (Join-Path $RepoRoot "README.md") (Join-Path $StageDir "README.md")

    $ZipPath = Join-Path $DistDir "CaptureTool-Portable-v$Version-x64.zip"
    if (Test-Path $ZipPath) {
        Remove-Item -Force $ZipPath
    }
    Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal
    Remove-Item -Recurse -Force $StageDir
    Write-Host "Created portable archive: $ZipPath"

    # 2. Inno Setup EXE installer (if ISCC.exe is installed)
    $Iscc = $null
    $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        $Iscc = $cmd.Source
    } else {
        $candidates = @(
            "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
            "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
            "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
        )
        foreach ($candidate in $candidates) {
            if ($candidate -and (Test-Path $candidate)) {
                $Iscc = $candidate
                break
            }
        }
    }

    if ($Iscc) {
        Write-Host "Building Windows installer with $Iscc..."
        $IssPath = Join-Path $RepoRoot "installer\windows\CaptureTool.iss"
        & $Iscc "/DAppVersion=$Version" $IssPath
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC failed with exit code $LASTEXITCODE"
        }
        Write-Host "Created installer: $(Join-Path $DistDir "CaptureTool-Setup-v$Version-x64.exe")"
    } elseif ($RequireInstaller) {
        throw "Inno Setup (ISCC.exe) was not found. Install Inno Setup 6 to build the .exe installer."
    } else {
        Write-Warning "Inno Setup (ISCC.exe) not found locally; skipped .exe installer (portable .zip was created). Install Inno Setup 6 or push a v* tag to let GitHub Actions build the installer."
    }

    # 3. SHA256SUMS.txt
    $artifacts = Get-ChildItem -Path $DistDir -File | Where-Object { $_.Extension -in ".exe", ".zip" } | Sort-Object Name
    $checksumLines = foreach ($file in $artifacts) {
        $hash = (Get-FileHash -Path $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $($file.Name)"
    }
    $ChecksumPath = Join-Path $DistDir "SHA256SUMS.txt"
    $checksumLines | Set-Content -Path $ChecksumPath -Encoding UTF8
    Write-Host "Wrote checksums: $ChecksumPath"
} finally {
    Pop-Location
}
