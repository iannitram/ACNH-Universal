# The Windows half of tools/release_zip.sh (issue #846): zip a folder, holding the folder itself by its name, with
# every entry in ordinal path order and dated by its file's UTC time, so the same folder makes the same bytes on any
# runner. Compress-Archive dates folder entries "now" and stops on a pre-1980 date without failing the call; this
# fails on any error. The times are set first by tools/normalise_times.sh.
# usage: powershell -NoProfile -File tools/release_zip.ps1 <folder> <zip to write>
param(
    [Parameter(Mandatory = $true)][string]$Folder,
    [Parameter(Mandatory = $true)][string]$Zip
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$src = (Resolve-Path -LiteralPath $Folder).ProviderPath.TrimEnd('\')
$base = Split-Path -Parent $src
$name = Split-Path -Leaf $src
$items = @(Get-Item -LiteralPath $src) + @(Get-ChildItem -LiteralPath $src -Recurse -Force)
$entries = foreach ($item in $items) {
    $rel = $item.FullName.Substring($base.Length + 1).Replace('\', '/')
    if ($item.PSIsContainer) { $rel += '/' }
    [pscustomobject]@{ Name = $rel; Item = $item }
}
# Ordinal order (Sort-Object follows the culture): the same on every machine.
$sorted = [System.Collections.Generic.List[object]]::new()
foreach ($e in $entries) { $sorted.Add($e) }
$sorted.Sort([System.Comparison[object]] { param($a, $b) [string]::CompareOrdinal($a.Name, $b.Name) })

$out = [System.IO.File]::Open($Zip, [System.IO.FileMode]::CreateNew)
try {
    $archive = [System.IO.Compression.ZipArchive]::new($out, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($e in $sorted) {
            $entry = $archive.CreateEntry($e.Name, [System.IO.Compression.CompressionLevel]::Optimal)
            # The UTC clock time, whatever the runner's zone: a zip time has no zone.
            $entry.LastWriteTime = [System.DateTimeOffset]::new($e.Item.LastWriteTimeUtc.Ticks, [System.TimeSpan]::Zero)
            if (-not $e.Item.PSIsContainer) {
                $in = [System.IO.File]::OpenRead($e.Item.FullName)
                $stream = $entry.Open()
                try { $in.CopyTo($stream) } finally { $stream.Dispose(); $in.Dispose() }
            }
        }
    } finally { $archive.Dispose() }
} catch {
    $out.Dispose()
    Remove-Item -LiteralPath $Zip -Force -ErrorAction SilentlyContinue
    throw
}
$out.Dispose()
