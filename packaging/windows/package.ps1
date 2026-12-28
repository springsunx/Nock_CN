param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^[0-9A-Za-z][0-9A-Za-z._-]*$')]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$outDir = Join-Path $PSScriptRoot 'out'
$component = Join-Path $PSScriptRoot 'foo_mediacontrol.fb2k-component'
# Pin the reviewed dual-architecture release, never pick up an ESLyric probe build.
$componentHash = '90B9EED82CD5ECEFAC23EFFFE73EB5E3F4A14A8667F6C025AA7B6F5B0F45AE86'
$files = @(
    Join-Path $repoRoot 'target\release\nock.exe'
    Join-Path $repoRoot 'target\release\rs.exe'
    Join-Path $repoRoot 'LICENSE'
    Join-Path $repoRoot 'README.md'
    Join-Path $repoRoot 'ocr\README.md'
    $component
    Join-Path $PSScriptRoot 'foobar2000-安装说明.txt'
)
foreach ($file in $files) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf) -or (Get-Item -LiteralPath $file).Length -eq 0) {
        throw "Missing or empty portable component: $file"
    }
}
if ((Get-FileHash -LiteralPath $component -Algorithm SHA256).Hash -ne $componentHash) {
    throw "Unexpected foo_mediacontrol component. See plugins/foobar-mediacontrol/README.md."
}
function Get-BundleEntryName([string]$file) {
    if ($file -eq (Join-Path $repoRoot 'ocr\README.md')) { return 'ocr/README.md' }
    $name = [IO.Path]::GetFileName($file)
    if ($name -eq 'nock.exe') { return 'Nock.exe' }
    if ([IO.Path]::GetDirectoryName($file) -eq $PSScriptRoot) { return "foobar2000/$name" }
    return $name
}
New-Item -ItemType Directory -Path $outDir -Force | Out-Null
$bundle = Join-Path $outDir "Nock-portable-$Version.zip"
$pending = Join-Path $outDir ("pending-{0}.zip" -f [guid]::NewGuid())
Add-Type -AssemblyName System.IO.Compression.FileSystem
try {
    $archive = [System.IO.Compression.ZipFile]::Open($pending, 'Create')
    try {
        foreach ($file in $files) {
            $name = Get-BundleEntryName $file
            [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file, $name) | Out-Null
        }
    } finally {
        $archive.Dispose()
    }
    # Verify the actual archive before replacing an existing release.
    $archive = [System.IO.Compression.ZipFile]::OpenRead($pending)
    try {
        foreach ($file in $files) {
            $name = Get-BundleEntryName $file
            $entry = $archive.GetEntry($name)
            if ($null -eq $entry -or $entry.Length -ne (Get-Item -LiteralPath $file).Length) {
                throw "Missing or incomplete portable archive entry: $name"
            }
            $stream = $entry.Open()
            try {
                $hash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
                if ($hash -ne (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash) {
                    throw "Portable archive checksum mismatch: $name"
                }
            } finally {
                $stream.Dispose()
            }
        }
    } finally {
        $archive.Dispose()
    }
    Move-Item -LiteralPath $pending -Destination $bundle -Force
} finally {
    if (Test-Path -LiteralPath $pending) { Remove-Item -LiteralPath $pending }
}
Write-Output "Built and verified: $bundle"
