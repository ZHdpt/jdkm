#Requires -Version 7.0
# Validate local links in the rendered documents. No network is required.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$html = @{}
$files = @(Get-ChildItem -LiteralPath $root -Filter '*.md' -File)
$files += Get-ChildItem -LiteralPath (Join-Path $root 'docs') -Recurse -Filter '*.md' -File
foreach ($file in $files) {
    $content = (ConvertFrom-Markdown -LiteralPath $file.FullName).Html
    if ($content -match '\]\(') { throw "Unrendered Markdown in $($file.Name)" }
    foreach ($table in [regex]::Matches($content, '(?s)<table>.*?</table>')) {
        $columns = [regex]::Matches($table.Value, '<th\b').Count
        foreach ($row in [regex]::Matches($table.Value, '(?s)<tr>.*?</tr>')) {
            if ([regex]::Matches($row.Value, '<t[hd]\b').Count -ne $columns) {
                throw "Malformed table in $($file.Name)"
            }
        }
    }
    $html[$file.FullName] = $content
}
$count = 0
foreach ($path in $html.Keys) {
    foreach ($match in [regex]::Matches($html[$path], '<a href="([^"]+)"')) {
        $ref = [Net.WebUtility]::HtmlDecode($match.Groups[1].Value)
        if ($ref -match '^https?://') { continue }
        $file, $id = [Uri]::UnescapeDataString($ref).Split('#', 2)
        $target = if ($file) { [IO.Path]::GetFullPath($file, [IO.Path]::GetDirectoryName($path)) } else { $path }
        if (!$id -and [IO.Path]::GetExtension($target) -ne '.md' -and
            $target.StartsWith($root + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase) -and
            (Test-Path -LiteralPath $target -PathType Leaf)) {
            $count++
            continue
        }
        if (!$html.ContainsKey($target) -or ($id -and !$html[$target].Contains('id="' + $id + '"'))) {
            throw "Broken link $ref in $path"
        }
        $count++
    }
}
"Verified $count local links across $($html.Count) documents."
