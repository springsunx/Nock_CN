$ErrorActionPreference = 'Stop'
$executable = (Get-Item -LiteralPath (Join-Path $PSScriptRoot 'Nock.exe')).FullName
$nativeManifestPath = Join-Path $PSScriptRoot 'nock-native-host.json'
$hostName = 'com.nock.chrome_volume'
$nativeManifest = @{
    name = $hostName
    description = 'Nock web player volume'
    path = $executable
    type = 'stdio'
    allowed_origins = @('chrome-extension://dhfobmfdlekiafdgiidbpooofodeboll/')
}

[System.IO.File]::WriteAllText($nativeManifestPath, ($nativeManifest | ConvertTo-Json),
    [System.Text.UTF8Encoding]::new($false))
$registryPath = "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$hostName"
New-Item -Path $registryPath -Force | Out-Null
Set-Item -LiteralPath $registryPath -Value $nativeManifestPath
Write-Host 'Nock Native Messaging host registered.'
