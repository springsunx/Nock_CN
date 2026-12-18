param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^[0-9A-Za-z][0-9A-Za-z._-]*$')]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$outDir = Join-Path $PSScriptRoot 'out'
$files = @('target\release\nock.exe', 'target\release\rs.exe', 'LICENSE', 'README.md') |
    ForEach-Object { Join-Path $repoRoot $_ }
foreach ($file in $files) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "Missing portable component: $file"
    }
}
New-Item -ItemType Directory -Path $outDir -Force | Out-Null
$bundle = Join-Path $outDir "Nock-portable-$Version.zip"
Compress-Archive -LiteralPath $files -DestinationPath $bundle -Force

# Verify the actual ZIP rather than only the staging inputs.
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($bundle)
try {
    foreach ($name in @('nock.exe', 'rs.exe', 'LICENSE', 'README.md')) {
        $entry = $archive.GetEntry($name)
        if ($null -eq $entry -or $entry.Length -eq 0) {
            throw "Missing or empty portable archive entry: $name"
        }
    }
} finally {
    $archive.Dispose()
}
Write-Output "Built and verified: $bundle"
