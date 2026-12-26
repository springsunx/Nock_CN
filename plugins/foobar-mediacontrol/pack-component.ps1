param([Parameter(Mandatory = $true)][string]$FoobarSdk)
$ErrorActionPreference = 'Stop'
$FoobarSdk = (Resolve-Path -LiteralPath $FoobarSdk).Path
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$build = "$root/target/foobar-mediacontrol"
$dll = 'foo_mediacontrol.dll'
$files = [ordered]@{
    $dll = "$build/Win32/$dll"
    "x64/$dll" = "$build/x64/$dll"
    'LICENSE-foo_mediacontrol.txt' = "$PSScriptRoot/LICENSE-foo_mediacontrol.txt"
    'LICENSE-foobar2000-SDK.txt' = "$FoobarSdk/sdk-license.txt"
    'LICENSE-pfc.txt' = "$FoobarSdk/pfc/pfc-license.txt"
}
foreach ($name in @($dll,"x64/$dll")) {
    $bytes = [IO.File]::ReadAllBytes($files[$name])
    $pe = [BitConverter]::ToInt32($bytes, 0x3c)
    $machine = if ($name -eq $dll) { 0x14c } else { 0x8664 }
    if ([BitConverter]::ToUInt32($bytes, $pe) -ne 0x4550 -or
        [BitConverter]::ToUInt16($bytes, $pe + 4) -ne $machine -or
        [Text.Encoding]::ASCII.GetString($bytes) -notmatch 'Windows Media Controls \(Nock\)') {
        throw "Wrong component or architecture for $name"
    }
}
$out = "$root/packaging/windows/foo_mediacontrol.fb2k-component"
$tmp = "$build/$([guid]::NewGuid()).zip"
try {
    $archive = [IO.Compression.ZipFile]::Open($tmp, 'Create')
    try {
        foreach ($entry in $files.GetEnumerator()) {
            $data = [IO.File]::ReadAllBytes($entry.Value)
            if (!$data.Length) { throw "Empty entry: $($entry.Key)" }
            $item = $archive.CreateEntry($entry.Key)
            $item.LastWriteTime = [DateTimeOffset]::new(2000,1,1,0,0,0,[TimeSpan]::Zero)
            $stream = $item.Open()
            try { $stream.Write($data, 0, $data.Length) } finally { $stream.Dispose() }
        }
    } finally { $archive.Dispose() }
    Move-Item -LiteralPath $tmp -Destination $out -Force
    (Get-FileHash -LiteralPath $out -Algorithm SHA256).Hash
} finally {
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp }
}
