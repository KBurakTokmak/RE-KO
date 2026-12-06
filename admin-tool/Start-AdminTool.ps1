param([string]$Db, [string]$ClientDir, [int]$Port = 0, [switch]$SkipBuild, [switch]$NoBrowser)

# Starts the RE-KO admin tool: installs the Rust toolchain if it is missing, builds the
# tool and opens it in the default browser. Pick the save in the page (or pass -Db).
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $projectRoot 'scripts/ClientDir.ps1')

function Update-PathFromSystem {
    $machine = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $user = [Environment]::GetEnvironmentVariable('Path', 'User')
    $env:Path = "$machine;$user"
}

Push-Location $projectRoot
try {
    # The item tables (names, limits, slots) come from the client's Data folder.
    $null = Resolve-ClientDir $projectRoot $ClientDir

    $cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        if (Test-Path (Join-Path $cargoBin 'cargo.exe')) {
            $env:Path = "$cargoBin;$env:Path"
        }
        else {
            if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
                throw 'Rust is not installed and winget is unavailable. Install Rust from https://rustup.rs and run this again.'
            }
            Write-Host 'Rust is not installed; installing it with winget (one time)...'
            winget install --id Rustlang.Rustup -e --silent --accept-package-agreements --accept-source-agreements
            Update-PathFromSystem
            $env:Path = "$cargoBin;$env:Path"
            if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
                throw 'Rust was installed but cargo is not on PATH yet. Close this window and start the tool again.'
            }
        }
    }

    if (-not $SkipBuild) {
        cargo build --release -p reko-admin
        if ($LASTEXITCODE -ne 0) { throw 'Admin tool build failed (the MSVC build tools are required by Rust on Windows; see admin-tool/README.md).' }
    }
    $exe = Join-Path $projectRoot 'target/release/reko-admin.exe'
    if (-not (Test-Path -LiteralPath $exe)) { throw 'Admin tool is not built; run without -SkipBuild.' }

    $arguments = @()
    if ($Db) { $arguments += @('--db', $Db) }
    if ($Port -gt 0) { $arguments += @('--port', $Port) }
    if ($NoBrowser) { $arguments += '--no-open' }
    & $exe @arguments
    if ($LASTEXITCODE -ne 0) { throw "Admin tool exited with code $LASTEXITCODE." }
}
finally {
    Pop-Location
}
