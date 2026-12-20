#Requires -Version 7.0
# Run in a clean pwsh process to keep all environment changes local.
param(
    [switch]$WorkspaceCache,
    [switch]$Package
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
function Invoke-JdkmCargo {
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "cargo $args failed with exit code $LASTEXITCODE" }
}
Push-Location -LiteralPath $root
try {
    # Different staged trees can have the same package name and timestamps.
    # Always compile in the source tree being tested, even with inherited overrides.
    $env:CARGO_TARGET_DIR = Join-Path $root 'target'
    if ($WorkspaceCache) {
        if (!$IsWindows) { throw 'The workspace SDK cache is Windows-only.' }
        $env:CARGO_HOME = (Resolve-Path -LiteralPath '.cargo-cache\offline').Path
        $sdk = (Resolve-Path -LiteralPath '.cargo-cache\ms-sdk\lib').Path
        $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
        $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if (!$vs) { throw 'MSVC x64 build tools missing.' }
        $version = (Get-Content -LiteralPath "$vs\VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt" -Raw).Trim()
        $vc = "$vs\VC\Tools\MSVC\$version"
        $env:Path = "$vc\bin\Hostx64\x64;$env:Path"
        $env:LIB = "$vc\lib\x64;$sdk;$env:LIB"
    }
    $env:CARGO_NET_OFFLINE = 'true'
    & "$PSScriptRoot/check-docs.ps1"
    Invoke-JdkmCargo fmt --all '--' --check
    Invoke-JdkmCargo clippy --locked --offline --all-targets '--' -D warnings
    Invoke-JdkmCargo test --locked --offline --quiet
    if ($Package) {
        & "$PSScriptRoot/package.ps1"
    } else {
        Invoke-JdkmCargo build --release --locked --offline
    }
} finally {
    Pop-Location
}
