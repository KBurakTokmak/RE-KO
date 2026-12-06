param([string]$Db, [string]$ClientDir, [int]$Port = 0, [switch]$SkipBuild, [switch]$NoBrowser)

# Starts the RE-KO drop tool (read-only drop rate browser): installs the Rust toolchain if it is
# missing, builds the tool and opens it in the default browser. Pick the save in the page (or pass -Db;
# the default is reko.db at the repository root).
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
    $rustupExe = Join-Path $cargoBin 'rustup.exe'
    $hasWinget = [bool](Get-Command winget -ErrorAction SilentlyContinue)

    # 1. Rust itself (rustup).
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue) -and -not (Test-Path $rustupExe)) {
        Write-Host 'Rust is not installed; installing it (one time)...'
        if ($hasWinget) {
            winget install --id Rustlang.Rustup -e --silent --accept-package-agreements --accept-source-agreements
        }
        else {
            $dir = Join-Path ([IO.Path]::GetTempPath()) ('rustup-' + [guid]::NewGuid().ToString('N'))
            New-Item -ItemType Directory -Path $dir | Out-Null
            $installer = Join-Path $dir 'rustup-init.exe'
            Invoke-WebRequest -UseBasicParsing -Uri 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe' -OutFile $installer
            & $installer -y --default-toolchain stable-msvc
            if ($LASTEXITCODE -ne 0) { throw 'rustup-init failed. Install Rust from https://rustup.rs and run this again.' }
        }
        Update-PathFromSystem
    }
    if (Test-Path $cargoBin) { $env:Path = "$cargoBin;$env:Path" }

    # 2. A default toolchain (rustup alone installs none).
    $cargoWorks = $false
    if (Get-Command cargo -ErrorAction SilentlyContinue) {
        # The shim exists without a toolchain but `cargo -V` then fails.
        try {
            $previous = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
            $cargoWorks = ((cargo -V 2>&1 | Out-String) -match 'cargo \d')
        }
        finally { $ErrorActionPreference = $previous }
    }
    if (-not $cargoWorks -and (Test-Path $rustupExe)) {
        Write-Host 'Selecting the stable MSVC Rust toolchain (downloads about 200 MB)...'
        & $rustupExe default stable-msvc
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'Rust was installed but cargo is not on PATH yet. Close this window and start the tool again.'
    }

    # 3. The MSVC linker that Rust needs on Windows.
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $msvc = $null
    if (Test-Path $vswhere) {
        $msvc = & $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    }
    if (-not $msvc) {
        $installCommand = 'winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-package-agreements --accept-source-agreements --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"'
        Write-Host ''
        Write-Host 'The Visual Studio C++ Build Tools are missing; Rust needs them to build on Windows.'
        Write-Host 'Installing them now: Windows will show an administrator (UAC) prompt, the download is several GB'
        Write-Host 'and it can take a long time. Please keep this window open.'
        $ok = $false
        if ($hasWinget) {
            Invoke-Expression $installCommand
            $ok = ($LASTEXITCODE -eq 0)
        }
        if (-not $ok) {
            throw "Could not install the C++ Build Tools automatically. Run this command yourself, then start the tool again:`n$installCommand"
        }
    }

    if (-not $SkipBuild) {
        cargo build --release -p reko-drops
        if ($LASTEXITCODE -ne 0) { throw 'Drop tool build failed (the MSVC build tools are required by Rust on Windows; see drop-tool/README.md).' }
    }
    $exe = Join-Path $projectRoot 'target/release/reko-drops.exe'
    if (-not (Test-Path -LiteralPath $exe)) { throw 'Drop tool is not built; run without -SkipBuild.' }

    $arguments = @()
    if ($Db) { $arguments += @('--db', $Db) }
    if ($Port -gt 0) { $arguments += @('--port', $Port) }
    if ($NoBrowser) { $arguments += '--no-open' }
    & $exe @arguments
    if ($LASTEXITCODE -ne 0) { throw "Drop tool exited with code $LASTEXITCODE." }
}
finally {
    Pop-Location
}
