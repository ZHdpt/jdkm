#Requires -Version 7.0
# Run with a cached Rust toolchain and crates. The two executable checks below
# print a version and perform a read-only local inventory with the sample.
using namespace System.IO
using namespace System.IO.Compression

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$triple = 'x86_64-pc-windows-msvc'
$root = Split-Path -Parent $PSScriptRoot

function Get-DependencyFiles($metadata, $files) {
    # Keep every resolved Windows crate, including build and test dependencies.
    # Some crates require more than one license, notably unicode-ident.
    foreach ($package in ($metadata.packages | Sort-Object name, version)) {
        if ($package.id -eq $metadata.resolve.root) { continue }
        $key = "$($package.name)-$($package.version)"
        $source = Split-Path -Parent $package.manifest_path
        $texts = @(Get-ChildItem -LiteralPath $source -File |
            Where-Object { $_.Name -match '^(LICENSE|UNLICENSE|NOTICE|COPYING)([-._]|$)' } |
            Sort-Object Name)
        if (!$package.license -or !$texts.Count) { throw "Missing license information for $key" }
        foreach ($text in $texts) {
            $files.Add("licenses/$key/$($text.Name)", $text.FullName)
        }
        "| $($package.name) | $($package.version) | $($package.license) | [texts](licenses/$key/) |"
    }
}

function New-VerifiedArchive($files, $archive, $binary) {
    $zip = [ZipFile]::Open($archive, [ZipArchiveMode]::Create)
    try {
        foreach ($file in $files.GetEnumerator()) {
            $entry = $zip.CreateEntry($file.Key)
            # Ignore timestamps from local Cargo caches and generated files.
            $entry.LastWriteTime = [DateTimeOffset]::new(1980, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
            $stream = $entry.Open()
            try {
                $bytes = [File]::ReadAllBytes($file.Value)
                $stream.Write($bytes, 0, $bytes.Length)
            } finally {
                $stream.Dispose()
            }
        }
    } finally {
        $zip.Dispose()
    }
    $zip = [ZipFile]::OpenRead($archive)
    try {
        if ($zip.Entries.Count -ne $files.Count) { throw 'Unexpected archive inventory' }
        foreach ($file in $files.GetEnumerator()) {
            $entry = $zip.GetEntry($file.Key)
            $stream = $entry.Open()
            try {
                $actual = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
            } finally {
                $stream.Dispose()
            }
            if ($actual -ne (Get-FileHash -LiteralPath $file.Value -Algorithm SHA256).Hash) {
                throw "Archive verification failed for $($file.Key)"
            }
        }
        [ZipFileExtensions]::ExtractToFile($zip.GetEntry('jdkm.exe'), $binary)
    } finally {
        $zip.Dispose()
    }
}

Push-Location -LiteralPath $root
try {
    if (!$IsWindows -or (rustc -vV) -notcontains "host: $triple") {
        throw "Packaging requires a native $triple Rust host"
    }
    $guide = (Get-Item -LiteralPath 'docs/m6.md').FullName
    $design = Get-Content -LiteralPath 'docs/design.md' -Raw
    $sample = [regex]::Match($design, '(?ms)^### Example profile\r?$.*?^\x60{3}toml\r?\n(.+?)^\x60{3}\r?$')
    if (!$sample.Success) { throw 'Missing TOML example in docs/design.md' }

    $json = cargo metadata --locked --offline --format-version 1 --filter-platform $triple
    if ($LASTEXITCODE) { throw 'Cannot resolve locked Windows dependencies offline' }
    $metadata = $json | ConvertFrom-Json
    $project = $metadata.packages | Where-Object id -eq $metadata.resolve.root
    $version = $project.version
    $notes = "docs/releases/v$version.md"
    foreach ($required in @('LICENSE', $notes)) {
        if (!(Test-Path -LiteralPath $required -PathType Leaf) -or
            [string]::IsNullOrWhiteSpace((Get-Content -LiteralPath $required -Raw))) {
            throw "Missing or empty release file $required"
        }
    }
    $stem = "$($project.name)-$version-windows-x64"
    $release = Join-Path $root 'target/release/jdkm.exe'
    $build = cargo build --release --locked --offline --bin jdkm --target-dir target --message-format=json-render-diagnostics |
        ConvertFrom-Json | Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -ceq 'jdkm' }
    if ($LASTEXITCODE -or $build.executable -ne $release) {
        throw "Expected a successful native release build at $release"
    }
    $reported = & $release --version
    if ($LASTEXITCODE -or $reported -cne "jdkm $version") { throw 'Binary and manifest versions differ' }
    # A developer desktop commonly supplies these DLLs. A clean guest did
    # not. Import names are NUL-terminated ASCII in the Windows image.
    $image = [Text.Encoding]::ASCII.GetString([File]::ReadAllBytes($release))
    if ($image -match '(?i)(vcruntime|msvcp|concrt)14[0-9](?:_[0-9]+)?d?\.dll\x00') {
        throw 'The standalone executable requires the VC++ redistributable. Check the MSVC crt-static build flags.'
    }

    $out = Join-Path $root "target/package/$stem"
    [void][Directory]::CreateDirectory($out)
    $work = Join-Path $out ([Guid]::NewGuid().ToString('N'))
    [void](New-Item -ItemType Directory -Path $work)
    $outputs = @('jdkm.exe', "$stem.zip", 'SHA256SUMS')
    $config = Join-Path $work 'config.example.toml'
    $inventory = Join-Path $work 'DEPENDENCIES.md'
    try {
        [File]::WriteAllText($config, $sample.Groups[1].Value)
        $files = [ordered]@{
            'jdkm.exe' = $release
            'config.example.toml' = $config
            'docs/m6.md' = $guide
            $notes = Join-Path $root $notes
            'LICENSE' = Join-Path $root 'LICENSE'
            'README.md' = Join-Path $root 'README.md'
            'glossary.md' = Join-Path $root 'glossary.md'
            'AGENTS.md' = Join-Path $root 'AGENTS.md'
            'DEPENDENCIES.md' = $inventory
        }
        foreach ($note in Get-ChildItem -LiteralPath docs -File | Sort-Object Name) {
            if ($note.Name -match '^(m[1-5]|design|roadmap|field-test|qualification|configuration)\.md$' -or $note.Name -eq 'configuration-reference.toml') { $files.Add("docs/$($note.Name)", $note.FullName) }
        }
        $lines = @(
            "# $($project.name) $version dependencies"
            ''
            "The [project license](LICENSE) is $($project.license). See each dependency's license texts below."
            ''
            "Cargo.lock packages for $triple, including build and test dependencies."
            ''
            '| Crate | Version | License expression | Files |'
            '| --- | --- | --- | --- |'
            Get-DependencyFiles $metadata $files
        )
        [File]::WriteAllLines($inventory, [string[]]$lines)
        $binary = Join-Path $work 'jdkm.exe'
        New-VerifiedArchive $files (Join-Path $work "$stem.zip") $binary
        & $binary --offline --config $config list | Out-Null
        if ($LASTEXITCODE) { throw 'Extracted binary rejected the example or failed local inventory' }

        $checksums = foreach ($name in $outputs[0..1]) {
            $hash = (Get-FileHash -LiteralPath (Join-Path $work $name) -Algorithm SHA256).Hash
            if ($name -eq 'jdkm.exe' -and $hash -ne (Get-FileHash -LiteralPath $release).Hash) {
                throw 'The extracted executable differs from the standalone build'
            }
            "$($hash.ToLowerInvariant())  $name"
        }
        [File]::WriteAllLines((Join-Path $work 'SHA256SUMS'), [string[]]$checksums)
        foreach ($name in $outputs) {
            [File]::Move((Join-Path $work $name), (Join-Path $out $name), $true)
        }
        "Verified $($files.Count) ZIP entries in $out"
        $checksums
    } finally {
        # Only the known staging files in this invocation's new directory.
        foreach ($name in $outputs + @('config.example.toml', 'DEPENDENCIES.md')) {
            [File]::Delete((Join-Path $work $name))
        }
        [Directory]::Delete($work, $false)
    }
} finally {
    Pop-Location
}
