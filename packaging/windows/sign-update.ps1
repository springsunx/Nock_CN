# PowerShell 7 on Windows. Never place the signing key in the source tree.
param(
    [switch]$Initialize,
    [string]$Tag,
    [string]$Directory,
    [string]$Installer
)
$ErrorActionPreference = 'Stop'
$public = Join-Path $PSScriptRoot 'update-public.bin'
$keyPath = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Nock\release-key.dpapi'
$scope = [Security.Cryptography.DataProtectionScope]::CurrentUser
$key = [Security.Cryptography.ECDsaCng]::new(256)
try {
    if ($Initialize) {
        if ((Test-Path -LiteralPath $public) -or (Test-Path -LiteralPath $keyPath)) {
            throw 'Key already exists. Refusing to replace an existing release key.'
        }
        $null = New-Item -ItemType Directory -Force -Path (Split-Path $keyPath)
        $sealed = [Security.Cryptography.ProtectedData]::Protect($key.ExportPkcs8PrivateKey(), $null, $scope)
        [IO.File]::WriteAllBytes($keyPath, $sealed)
        [IO.File]::WriteAllBytes($public, $key.Key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob))
        return
    }
    $private = if ($env:NOCK_UPDATE_KEY) {
        [Convert]::FromBase64String($env:NOCK_UPDATE_KEY)
    } else {
        [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($keyPath), $null, $scope)
    }
    $used = 0
    $key.ImportPkcs8PrivateKey([byte[]]$private, [ref]$used)
    if ($used -ne $private.Length) { throw 'Invalid update signing key length.' }
    $blob = $key.Key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
    if ([Convert]::ToBase64String($blob) -cne [Convert]::ToBase64String([IO.File]::ReadAllBytes($public))) {
        throw 'Wrong update signing key.'
    }
    if ($Tag -cnotmatch '^(?:nock-cn-v\d+\.\d+\.\d+-|v)(\d+\.\d+\.\d+)$') { throw 'Invalid release tag.' }
    $version = $Matches[1]
    $exe = Join-Path $Directory "Nock-portable-$version.exe"
    if ((Get-Item -LiteralPath $exe).VersionInfo.ProductVersion -ne $version) { throw 'Binary/tag version mismatch.' }
    function Get-UpdateRecord($path) {
        $size = (Get-Item -LiteralPath $path).Length
        if ($size -le 0 -or $size -gt 64MB) { throw "Bad file size: $path" }
        "$size $((Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant())"
    }
    $lines = @(
        'Nock_CN/1'
        $Tag
        Get-UpdateRecord $exe
        Get-UpdateRecord (Join-Path $Directory 'rs.exe')
        if ($Installer) {
            if ((Split-Path $Installer -Leaf) -ne "NockSetup-$version.exe") { throw 'Unexpected setup file name.' }
            Get-UpdateRecord $Installer
        } else { '-' }
    )
    $log = Get-Content -Encoding utf8 (Join-Path $PSScriptRoot '../../CHANGELOG.md')
    $found = $false
    foreach ($line in $log) {
        if ($line.StartsWith('## ')) {
            if ($found) { break }
            $found = $line -match ('^## 简体中文定制版 ' + [regex]::Escape($version) + '(?![\d.])')
        }
        if ($found -and $line.StartsWith('- ')) { $lines += $line.Substring(2).Trim() }
    }
    $rsVersion = (Get-Item -LiteralPath (Join-Path $Directory 'rs.exe')).VersionInfo.FileVersion
    if ($rsVersion -notmatch '^\d+\.\d+\.\d+$') { throw 'Missing or invalid rs.exe version.' }
    $lines += "搜索服务版本 $rsVersion"
    $body = [Text.Encoding]::UTF8.GetBytes(($lines -join "`n"))
    if ($body.Length -gt 32000) { throw 'Update notes too large.' }
    $signature = $key.SignData($body, [Security.Cryptography.HashAlgorithmName]::SHA256)
    if ($signature.Length -ne 64 -or -not $key.VerifyData($body, $signature, [Security.Cryptography.HashAlgorithmName]::SHA256)) {
        throw 'Signing verification failed.'
    }
    [IO.File]::WriteAllBytes((Join-Path $Directory 'Nock-cn.update'), [byte[]]($signature + $body))
} finally {
    if ($private) { [Array]::Clear($private, 0, $private.Length) }
    $key.Dispose()
}
