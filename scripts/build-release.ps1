#requires -Version 5.1
<#
.SYNOPSIS
Builds Prosecco and packs a release: the Windows package, the two programs the
updater fetches, and the source they were built from.
.DESCRIPTION
Everything ends up in dist\Prosecco-v<version>:
  Prosecco-v<version>-Windows-x64.zip   the whole program, for a fresh installation
  Prosecco-Launcher.exe, prosecco.exe   the same two programs, for the updater
  Prosecco-v<version>-source.zip        the source, which the licence asks for
  SHA256SUMS.txt
Attach all of them to one GitHub release with the tag v<version>. Nothing is
uploaded from here, and the game is never started.

Both programs carry one build ID (commit and time), and are only packed when
they carry the same one. The source archive is compared with this folder file by
file before anything is built from it.
.PARAMETER Source
The source archive to publish. Without it one is made from git, which needs a
folder without uncommitted changes.
.PARAMETER TargetDir
Where cargo works. Defaults to CARGO_TARGET_DIR, then the target folder here.
.PARAMETER Jobs
How many things cargo may do at once. Lower it to keep the PC usable.
.PARAMETER PackageOnly
Packs programs that are built already.
.PARAMETER NoEngineCheck
Does not ask the engine whether its shader list is current. For tests of this script.
.PARAMETER OldShaderTable
Builds although the table of known translations is older than the translator.
Everyone then prepares every shader again after this release.
#>
[CmdletBinding()]
param(
    [string]$Source,
    [string]$TargetDir = $env:CARGO_TARGET_DIR,
    [int]$Jobs = 0,
    [string]$Out,
    [switch]$LocalUI,
    [switch]$PackageOnly,
    [switch]$NoEngineCheck,
    [switch]$OldShaderTable
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$repo = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..')).FullName
$launcherDir = Join-Path $repo 'launcher'
if (-not $TargetDir) { $TargetDir = Join-Path $repo 'target' }
$TargetDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDir)
$triple = 'x86_64-pc-windows-msvc'
$engineBuilt = Join-Path $TargetDir "$triple/release/vodka.exe"
$launcherBuilt = Join-Path $TargetDir 'launcher/release/larp-launcher.exe'
# The updater refuses anything larger (updater.rs, MAX_RELEASE_MEMBER).
$largest = 128MB

function Get-Sha([IO.Stream]$Stream) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { ([BitConverter]::ToString($sha.ComputeHash($Stream)) -replace '-', '').ToLowerInvariant() } finally { $sha.Dispose() }
}

function Get-FileSha([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try { Get-Sha $stream } finally { $stream.Dispose() }
}

# Runs a program in a folder with extra environment variables, and puts them back.
function Invoke-Step([string]$Dir, [hashtable]$Env, [scriptblock]$Command) {
    $before = @{}
    Push-Location -LiteralPath $Dir
    try {
        foreach ($name in $Env.Keys) {
            $before[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
            [Environment]::SetEnvironmentVariable($name, $Env[$name], 'Process')
        }
        # Cargo and pnpm report progress on stderr, which Windows PowerShell takes
        # for errors. Only the exit code counts.
        $ErrorActionPreference = 'Continue'
        $global:LASTEXITCODE = $null
        & $Command
        if ($LASTEXITCODE -ne 0) { throw "A build step in '$Dir' failed (exit code $LASTEXITCODE)." }
    } finally {
        Pop-Location
        foreach ($name in $before.Keys) {
            if ($null -eq $before[$name]) { Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue }
            else { [Environment]::SetEnvironmentVariable($name, $before[$name], 'Process') }
        }
    }
}

function Find-Dxc {
    if ($env:DXC) { return (Get-Command -Name $env:DXC -CommandType Application | Select-Object -First 1).Source }
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $newest = Get-ChildItem -LiteralPath $kits -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^\d+(\.\d+){3}$' -and (Test-Path -LiteralPath (Join-Path $_.FullName 'x64\dxc.exe')) } |
        Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
    if ($newest) { return Join-Path $newest.FullName 'x64\dxc.exe' }
    throw 'dxc.exe was not found. Install the Windows SDK, or set DXC to it.'
}

# ---- one version everywhere

function Get-CargoVersion([string]$Path) {
    $table = (Get-Content -LiteralPath $Path -Raw) -csplit '(?m)^(?=\[)' |
        Where-Object { $_ -cmatch '^(?:\[package\]|\[\[package\]\])\s' -and $_ -cmatch '(?m)^name\s*=\s*"larp-launcher"\s*$' }
    if (@($table).Count -ne 1 -or $table -cnotmatch '(?m)^version\s*=\s*"([^"]+)"\s*$') { throw "No launcher version in '$Path'." }
    $Matches[1]
}
$versions = [ordered]@{
    'src-tauri/Cargo.toml' = Get-CargoVersion (Join-Path $launcherDir 'src-tauri/Cargo.toml')
    'src-tauri/Cargo.lock' = Get-CargoVersion (Join-Path $launcherDir 'src-tauri/Cargo.lock')
    'src-tauri/tauri.conf.json' = (Get-Content -Raw -LiteralPath (Join-Path $launcherDir 'src-tauri/tauri.conf.json') | ConvertFrom-Json).version
    'package.json' = (Get-Content -Raw -LiteralPath (Join-Path $launcherDir 'package.json') | ConvertFrom-Json).version
}
$version = $versions['src-tauri/Cargo.toml']
if ($version -cnotmatch '^(?:[6-9]|[1-9]\d+)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$' -or @($versions.Values | Where-Object { $_ -cne $version }).Count) {
    throw "The versions disagree, or are not like 6.0.1: $(($versions.GetEnumerator() | ForEach-Object { "$($_.Key) $($_.Value)" }) -join ', ')."
}
foreach ($text in 'README.md', 'SETUP.md', 'CREDITS.md') {
    if (-not (Select-String -LiteralPath (Join-Path $repo $text) -SimpleMatch $version -Quiet)) { throw "$text is about another version than $version." }
}
$name = if ($version -eq "7.0.18") { "Prosecco-V7" } else { "Prosecco-v$version" }
if (-not $Out) { $Out = Join-Path $repo "dist/$name" }
$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
if (Test-Path -LiteralPath $Out) { throw "'$Out' is there already. Move it away first." }

# ---- the source

$work = Join-Path ([IO.Path]::GetTempPath()) ('prosecco-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
try {
    if (-not $Source) {
        $changed = & git -C $repo status --porcelain=v1 --untracked-files=all -- .
        if ($LASTEXITCODE -ne 0) { throw 'This folder is not under git. Pass -Source.' }
        if ($changed) { throw "There are uncommitted changes:`n$($changed -join "`n")" }
        $Source = Join-Path $work "$name-source.zip"
        & git -C $repo archive --format=zip "--output=$Source" HEAD
        if ($LASTEXITCODE -ne 0) { throw 'git archive failed.' }
    }
    $Source = (Resolve-Path -LiteralPath $Source).ProviderPath

    # What is published has to be what is built, down to the last file.
    $archive = [IO.Compression.ZipFile]::OpenRead($Source)
    try {
        $commit = $null
        $different = foreach ($entry in $archive.Entries) {
            if ($entry.FullName.EndsWith('/')) { continue }
            $stream = $entry.Open()
            try {
                if ($entry.FullName -ceq 'SOURCE.txt') {
                    $text = (New-Object IO.StreamReader($stream)).ReadToEnd()
                    if ($text -cmatch '(?m)^Commit ([0-9a-f]{40})\r?$') { $commit = $Matches[1] }
                    continue
                }
                $here = Join-Path $repo $entry.FullName
                if (-not (Test-Path -LiteralPath $here -PathType Leaf) -or (Get-Sha $stream) -ne (Get-FileSha $here)) { $entry.FullName }
            } finally { $stream.Dispose() }
        }
        $inSource = @{}
        foreach ($entry in $archive.Entries) { $inSource[$entry.FullName] = $true }
    } finally { $archive.Dispose() }
    if (-not $commit) { throw "'$Source' does not say which commit it is." }
    if ($different) { throw "The source archive differs from this folder:`n$(@($different | Select-Object -First 20) -join "`n")" }
    $unpublished = foreach ($folder in 'apps', 'crates', 'native/crates', 'native/shared/crates', 'shaders', 'third-party', 'launcher/src', 'launcher/public', 'launcher/src-tauri/src', 'licenses') {
        $path = Join-Path $repo $folder
        if (Test-Path -LiteralPath $path) {
            Get-ChildItem -LiteralPath $path -File -Recurse | ForEach-Object { $_.FullName.Substring($repo.Length + 1).Replace('\', '/') } | Where-Object { -not $inSource[$_] }
        }
    }
    if ($unpublished) { throw "These files are not in the source archive:`n$(@($unpublished | Select-Object -First 20) -join "`n")" }

    # ---- build

    if (-not $PackageOnly) {
        $buildId = $env:TEQUILA_BUILD_ID
        if ($buildId -cnotmatch '^[0-9a-f]{12}-[0-9]{14}$' -or !$buildId.StartsWith($commit.Substring(0,12))) { throw 'Use a shared Native build ID from the source commit. See V7-BUILD.md.' }
        if (!$env:TEQUILA_NATIVE_LIST -or (Get-FileSha $env:TEQUILA_NATIVE_LIST) -ne 'e051e20a5b211433cbe9ab3fce754279aa01c34e8e7f9d62eaccc9a44401e6f1') { throw 'Set TEQUILA_NATIVE_LIST to the verified V7 pipeline list. See V7-BUILD.md.' }
        $dxc = Find-Dxc
        $ui = @{ COREPACK_ENABLE_AUTO_PIN = '0'; COREPACK_ENABLE_DOWNLOAD_PROMPT = '0'; CI = 'true' }
        # The page first: it takes seconds, the engine takes many minutes.
        if ($LocalUI) {
            Invoke-Step $launcherDir $ui { node --test 'tests/*.test.mjs' }
            Invoke-Step $launcherDir $ui { & '.\node_modules\.bin\tsc.cmd' --noEmit }
            Invoke-Step $launcherDir $ui { & '.\node_modules\.bin\vite.cmd' build }
        } else {
            Invoke-Step $launcherDir $ui { pnpm install --frozen-lockfile }
            Invoke-Step $launcherDir $ui { pnpm run test }
            Invoke-Step $launcherDir $ui { pnpm run build }
        }
        if (!$env:TEQUILA_BUILD_ID -or !$env:TEQUILA_NATIVE_DIR) { throw 'Build the Native pair first. See V7-BUILD.md.' }
        foreach ($part in 'tequila-native.exe','tequila_native.dll') {
            if (!(Test-Path -LiteralPath (Join-Path $env:TEQUILA_NATIVE_DIR $part) -PathType Leaf)) {throw "Missing $part"}
        }

        # Folder names of this PC stay out of the programs.
        $flags = @("--remap-path-prefix=$repo=C:\Prosecco", '-C', 'link-arg=/PDBALTPATH:prosecco.pdb')
        if ($env:USERPROFILE) { $flags = @("--remap-path-prefix=$($env:USERPROFILE)=C:\Build") + $flags }
        $common = @{
            RUSTFLAGS = $null
            DXC = $dxc
            VODKA_BUILD_ID = $buildId
            VODKA_SOURCE_COMMIT = $commit
            PROSECCO_LAUNCHER_ID = $buildId
        }
        $jobArgs = @(if ($Jobs -gt 0) { '--jobs', "$Jobs" })
        $engine = $common.Clone()
        $engine.CARGO_TARGET_DIR = $TargetDir
        $engine.CARGO_ENCODED_RUSTFLAGS = (@('-C', 'target-cpu=x86-64-v3') + $flags) -join [char]31
        Invoke-Step $repo $engine { cargo build --release --locked -p larp --target $triple @jobArgs }
        $window = $common.Clone()
        $window.CARGO_TARGET_DIR = Join-Path $TargetDir 'launcher'
        $window.CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
        Invoke-Step (Join-Path $launcherDir 'src-tauri') $window { cargo build --release --locked @jobArgs }
    }

    # ---- are these two a pair, and of this source

    $latin = [Text.Encoding]::GetEncoding(28591)
    $engineText = $latin.GetString([IO.File]::ReadAllBytes($engineBuilt))
    $launcherText = $latin.GetString([IO.File]::ReadAllBytes($launcherBuilt))
    $ids = @([regex]::Matches($engineText, 'VODKA-BUILD-ID:([0-9a-f]{12}-\d{14});') | ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique)
    if ($ids.Count -ne 1 -or -not $ids[0].StartsWith($commit.Substring(0, 12))) { throw "The engine was not built from this source: $($ids -join ', ')." }
    $id = $ids[0]
    if (-not $launcherText.Contains("VODKA-BUILD-ID:$id;PROSECCO-LAUNCHER:${version}:${version};PROSECCO-LAUNCHER-ID:$id;")) {
        throw 'The launcher and the engine are not from the same build.'
    }
    # The original 6.0.0 folder importer only inspects the first prefix.
    $first = $launcherText.IndexOf("PROSECCO-LAUNCHER:", [StringComparison]::Ordinal)
    if ($first -ne $launcherText.IndexOf("PROSECCO-LAUNCHER:${version}:${version};PROSECCO-LAUNCHER-ID:$id;", [StringComparison]::Ordinal)) {
        throw "This launcher would be rejected by the 6.0.0 folder importer."
    }
    foreach ($user in @($env:USERNAME, $env:USER) | Where-Object { $_ -and $_ -notin 'root', 'runneradmin' }) {
        foreach ($program in @(@('engine', $engineText), @('launcher', $launcherText))) {
            $wide = $latin.GetString([Text.Encoding]::Unicode.GetBytes("Users\$user"))
            foreach ($trace in "Users\$user", "Users/$user", "Users\\$user", $wide) {
                if ($program[1].IndexOf($trace, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "The $($program[0]) contains the name of this Windows account." }
            }
        }
    }
    foreach ($built in $engineBuilt, $launcherBuilt) {
        if ((Get-Item -LiteralPath $built).Length -gt $largest) { throw "'$built' is too large for the updater." }
    }
    if (-not $NoEngineCheck) {
        $clean = @{}
        foreach ($variable in Get-ChildItem Env: | Where-Object Name -Like 'LARP_*') { $clean[$variable.Name] = $null }
        Invoke-Step $repo $clean { & $engineBuilt shader-key --source-root $repo }
        # Only with a table of known translations made from these very sources do players keep
        # the shaders an update leaves as they were (shader_cache.rs).
        if (-not $OldShaderTable) {
            try { Invoke-Step $repo $clean { & $engineBuilt shader-key } }
            catch {
                throw ("The table of known translations is older than the translator. Make it again with " +
                    "'vodka.exe shader-manifest --check --out crates/larp-shader/translation <game folder>', then build once more. " +
                    "Or pass -OldShaderTable, and everyone prepares every shader again. ($_)")
            }
        }
    }

    # Native prepares its own shaders and device-specific pipelines locally.
    # No portable desktop shader pack is used on this route.

    # ---- pack

    $files = [ordered]@{ 'Prosecco-Launcher.exe' = $launcherBuilt; 'prosecco.exe' = $engineBuilt }
    foreach ($text in 'README.md', 'SETUP.md', 'CREDITS.md', 'LICENSE', 'TEST-VERSION.md', 'native/UPSTREAM-ATTRIBUTION.md', 'V7-BUILD.md') { $files[$text] = Join-Path $repo $text }
    foreach ($folder in 'licenses', 'mod packages') {
        foreach ($file in Get-ChildItem -LiteralPath (Join-Path $repo $folder) -File -Recurse | Sort-Object FullName) {
            $files[$file.FullName.Substring($repo.Length + 1).Replace('\', '/')] = $file.FullName
        }
    }
    foreach ($licence in 'Outfit-OFL.txt', 'Figtree-OFL.txt', 'D3D12MA-LICENSE.txt', 'NIS-LICENSE.txt', 'VI-Ultrawide-CREDITS.txt', 'Opus-COPYING.txt',
        'libdeflate-COPYING.txt', 'VISE-main-LICENSE.txt', 'Dependencies.txt', 'AMER/LICENSE', 'AMER/NOTICE', 'AMER/CREDITS.md') {
        if (-not $files.Contains("licenses/$licence")) { throw "licenses/$licence is missing." }
    }
    # Do not ship the retired renderer's shader archives or route.
    # Says that this folder is a whole Prosecco, which keeps its data beside it (paths.rs).
    $marker = Join-Path $work 'prosecco-portable.txt'
    [IO.File]::WriteAllText($marker, '')
    $files['prosecco-portable.txt'] = $marker

    $ready = Join-Path $work 'release'
    New-Item -ItemType Directory -Path $ready | Out-Null
    $package = Join-Path $ready "$name-Windows-x64.zip"
    $archive = [IO.Compression.ZipFile]::Open($package, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entry in $files.Keys) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $files[$entry], $entry, [IO.Compression.CompressionLevel]::Optimal)
        }
    } finally { $archive.Dispose() }
    # Read back what was written, not what was meant.
    $archive = [IO.Compression.ZipFile]::OpenRead($package)
    try {
        if ($archive.Entries.Count -ne $files.Count) { throw 'The package is not complete.' }
        foreach ($entry in $archive.Entries) {
            $stream = $entry.Open()
            try { if ((Get-Sha $stream) -ne (Get-FileSha $files[$entry.FullName])) { throw "'$($entry.FullName)' did not survive packing." } } finally { $stream.Dispose() }
        }
    } finally { $archive.Dispose() }
    Copy-Item -LiteralPath $launcherBuilt -Destination (Join-Path $ready 'Prosecco-Launcher.exe')
    Copy-Item -LiteralPath $engineBuilt -Destination (Join-Path $ready 'prosecco.exe')
    Copy-Item -LiteralPath $Source -Destination (Join-Path $ready "$name-source.zip")
    $sums = foreach ($file in Get-ChildItem -LiteralPath $ready -File | Sort-Object Name) { "$(Get-FileSha $file.FullName)  $($file.Name)" }
    [IO.File]::WriteAllText((Join-Path $ready 'SHA256SUMS.txt'), ($sums -join "`n") + "`n")

    New-Item -ItemType Directory -Path (Split-Path -Parent $Out) -Force | Out-Null
    Copy-Item -LiteralPath $ready -Destination $Out -Recurse
    Write-Host "Prosecco $version, build $id, Native only, $($files.Count) files, is in $Out"
    $sums | ForEach-Object { Write-Host "  $_" }
} finally {
    $resolvedWork = (Resolve-Path -LiteralPath $work -ErrorAction Stop).ProviderPath
    $tempRoot = (Resolve-Path -LiteralPath ([IO.Path]::GetTempPath())).ProviderPath.TrimEnd([char[]]'\/')
    if ((Split-Path -Parent $resolvedWork) -eq $tempRoot -and (Split-Path -Leaf $resolvedWork) -cmatch '^prosecco-[0-9a-f]{32}$' -and !((Get-Item -LiteralPath $resolvedWork).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $resolvedWork -Recurse -Force -ErrorAction SilentlyContinue
    }
}
