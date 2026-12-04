# Client folder lookup shared by the PowerShell scripts (dot-source this file).
# Order: -ClientDir, REKO_GAME_DIR, local-data/client-dir.txt, then ask once.
$script:ClientSha256 = '9513ecdf29e99bfee307fa8dc93ef64bf616d77d475d57fde906107f32169bb0'

function Get-Sha256([string]$Path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try { return ([System.BitConverter]::ToString($sha.ComputeHash($stream)) -replace '-', '') }
    finally { $stream.Dispose(); $sha.Dispose() }
}

function Find-ClientExe([string]$Folder) {
    if ($env:REKO_CLIENT_EXE -and (Test-Path -LiteralPath (Join-Path $Folder $env:REKO_CLIENT_EXE) -PathType Leaf)) {
        return (Join-Path $Folder $env:REKO_CLIENT_EXE)
    }
    foreach ($file in @(Get-ChildItem -LiteralPath $Folder -Filter '*.exe' -File -ErrorAction SilentlyContinue)) {
        if ((Get-Sha256 $file.FullName) -ieq $script:ClientSha256) { return $file.FullName }
    }
    return $null
}

function Test-ClientDir([string]$Folder) {
    if ([string]::IsNullOrWhiteSpace($Folder) -or -not (Test-Path -LiteralPath $Folder -PathType Container)) { return 'Folder does not exist.' }
    $data = Join-Path $Folder 'Data'
    if (-not (Test-Path -LiteralPath $data -PathType Container) -or -not @(Get-ChildItem -LiteralPath $data -Filter '*.tbl' -File -ErrorAction SilentlyContinue)) {
        return 'No Data folder with .tbl files found there.'
    }
    if (-not (Find-ClientExe $Folder)) { return 'The supported client executable was not found there.' }
    return $null
}

function Resolve-ClientDir([string]$Root, [string]$ClientDir) {
    $saved = Join-Path $Root 'local-data/client-dir.txt'
    $folder = $ClientDir
    if (-not $folder) { $folder = $env:REKO_GAME_DIR }
    if (-not $folder -and (Test-Path -LiteralPath $saved)) {
        $line = Get-Content -LiteralPath $saved -TotalCount 1
        if ($line) { $folder = "$line".Trim().Trim('"') }
        # A saved folder that moved or was emptied is asked for again.
        if ($folder -and (Test-ClientDir $folder)) {
            Write-Warning "Saved client folder '$folder' is no longer valid; please select it again."
            $folder = $null
        }
    }
    if (-not $folder) {
        Add-Type -AssemblyName System.Windows.Forms -ErrorAction SilentlyContinue
        try {
            $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
            $dialog.Description = 'Select your KO 1453 client folder (contains Data and the client executable)'
            if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { $folder = $dialog.SelectedPath }
        }
        catch { $folder = $null }
        if (-not $folder) { $folder = Read-Host 'Path to your KO 1453 client folder' }
    }
    if ($folder) { $folder = $folder.Trim().Trim('"') }
    $problem = Test-ClientDir $folder
    if ($problem) { throw "Invalid client folder '$folder': $problem Pass -ClientDir <path>, set REKO_GAME_DIR, or edit local-data/client-dir.txt." }
    $folder = (Resolve-Path -LiteralPath $folder).Path
    New-Item -ItemType Directory -Path (Split-Path -Parent $saved) -Force | Out-Null
    Set-Content -LiteralPath $saved -Value $folder -Encoding UTF8
    $env:REKO_GAME_DIR = $folder
    return $folder
}
