# Windows PowerShell 5.1. Test only the isolated portable copy and unique silent tracks.
param(
    [Parameter(Mandatory = $true)][string]$PlayerDir,
    [ValidateSet('Win32','x64')][string]$Platform = 'x64'
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$build = "$root/target/foobar-mediacontrol"
$id = [guid]::NewGuid().ToString('N')
$dir = (New-Item -ItemType Directory -Path (Join-Path $build "test-$id")).FullName
$exe = Join-Path $dir 'foobar2000.exe'
$components = if ($Platform -eq 'x64') { 'user-components-x64' } else { 'user-components' }
$plugin = "$dir/profile/$components/foo_mediacontrol"
New-Item -ItemType Directory -Path $plugin -Force | Out-Null
Copy-Item -LiteralPath "$PlayerDir/foobar2000.exe","$PlayerDir/components","$PlayerDir/runtime" -Destination $dir -Recurse
Get-ChildItem -LiteralPath $PlayerDir -File -Filter '*.dll' | Copy-Item -Destination $dir
New-Item -ItemType File -Path "$dir/portable_mode_enabled" | Out-Null
Copy-Item -LiteralPath "$build/$Platform/foo_mediacontrol.dll" -Destination $plugin
Copy-Item -LiteralPath "$root/assets/icon.png" -Destination "$dir/cover.png"
$trackA = "TestA-$id"
$trackB = "TestB-$id"
# 30 seconds, mono 16-bit PCM at 8000 Hz.
$wav = [IO.BinaryWriter]::new([IO.File]::Create("$dir/$trackA.wav"))
try {
    $wav.Write([char[]]'RIFF')
    $wav.Write(480036)
    $wav.Write([char[]]'WAVEfmt ')
    $wav.Write(16)
    $wav.Write([int16]1)
    $wav.Write([int16]1)
    $wav.Write(8000)
    $wav.Write(16000)
    $wav.Write([int16]2)
    $wav.Write([int16]16)
    $wav.Write([char[]]'data')
    $wav.Write(480000)
    $wav.Write([byte[]]::new(480000))
} finally { $wav.Dispose() }
Copy-Item -LiteralPath "$dir/$trackA.wav" -Destination "$dir/$trackB.wav"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Volume {
    [DllImport("user32.dll",CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr last, string name, string title);
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32.dll")]
    static extern IntPtr SendMessageTimeout(IntPtr hwnd,uint msg,IntPtr value,IntPtr l,uint flag,uint timeout,out IntPtr result);
    public static int Send(int process, uint msg, int value) {
        IntPtr h = IntPtr.Zero;
        while ((h = FindWindowEx(new IntPtr(-3),h,"Nock.FoobarVolume.v1",null)) != IntPtr.Zero) {
            int owner;
            GetWindowThreadProcessId(h,out owner);
            if (process != owner) continue;
            IntPtr result;
            if (SendMessageTimeout(h,0x8000+msg,new IntPtr(value),IntPtr.Zero,2,1500,out result) != IntPtr.Zero)
                return result.ToInt32();
        }
        return -1;
    }
}
'@
$managerType = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager,Windows.Media.Control,ContentType=WindowsRuntime]
$propsType = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties,Windows.Media.Control,ContentType=WindowsRuntime]
$asTask = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.IsGenericMethod -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation' + [char]96 + '1' } | Select-Object -First 1
function Resolve-Operation($op,$type) {
    $task = $asTask.MakeGenericMethod($type).Invoke($null,@($op))
    if (!$task.Wait(4000)) { throw 'Media timeout' }
    $task.Result
}
function Assert-Check($ok, $label) {
    if (!$ok) { throw "Failed $label" }
    "OK $label"
}
$manager = Resolve-Operation ($managerType::RequestAsync()) $managerType
function Find-Track($title) {
    for ($i=0; $i -lt 45; $i++) {
        if ($player.HasExited) {throw 'Test player exited'}
        foreach ($item in $manager.GetSessions()) {
            if ($item.SourceAppUserModelId -notmatch 'foobar2000') {continue}
            try { $meta = Resolve-Operation ($item.TryGetMediaPropertiesAsync()) $propsType } catch {continue}
            if ($meta.Title -eq $title) {return $item}
        }
        Start-Sleep -Milliseconds 200
    }
    throw "No test session for $title"
}
function Check-Position($session, $target, $tolerance) {
    for ($i=0; $i -lt 20; $i++) {
        Start-Sleep -Milliseconds 100
        $position = $session.GetTimelineProperties().Position.TotalSeconds
        if ([math]::Abs($target-$position) -lt $tolerance) { "OK position $position"; return }
    }
    throw "Expected $target got $position"
}
$player = Start-Process -FilePath $exe -WorkingDirectory $dir -WindowStyle Hidden -PassThru
try {
    for ($i=0; $i -lt 48; $i++) {
        if ([Volume]::Send($player.Id,1,0) -gt 0) { break }
        Start-Sleep -Milliseconds 200
    }
    Assert-Check (!$player.HasExited -and [Volume]::Send($player.Id,1,0) -gt 0) 'volume interface on isolated PID'
    Assert-Check ([math]::Abs([Volume]::Send($player.Id,2,72000)-72001) -le 1) 'volume -28 dB'
    Assert-Check (([Volume]::Send($player.Id,3,1) -band 131072) -ne 0) 'mute'
    Assert-Check (([Volume]::Send($player.Id,3,0) -band 131072) -eq 0) 'unmute'
    Assert-Check ([math]::Abs([Volume]::Send($player.Id,1,0)-72001) -le 1) 'volume restored'
    $launch = Start-Process -FilePath $exe -WorkingDirectory $dir -ArgumentList '/quiet',"""$dir\$trackA.wav""","""$dir\$trackB.wav""" -WindowStyle Hidden -PassThru
    if (!$launch.WaitForExit(10000)) { throw 'Test playlist load timed out' }
    $s = Find-Track $trackA
    for ($i=0; $i -lt 30; $i++) {
        $meta = Resolve-Operation ($s.TryGetMediaPropertiesAsync()) $propsType
        if ($s.GetPlaybackInfo().Controls.IsPlaybackPositionEnabled -and $null -ne $meta.Thumbnail) { break }
        Start-Sleep -Milliseconds 100
    }
    Assert-Check ($s.GetPlaybackInfo().Controls.IsPlaybackPositionEnabled) 'seek enabled'
    Assert-Check ($null -ne $meta.Thumbnail) 'cover art'
    Assert-Check ($s.GetTimelineProperties().EndTime.TotalSeconds -eq 30) 'duration'
    Assert-Check (Resolve-Operation ($s.TryChangePlaybackPositionAsync(112500000)) ([bool])) 'playing seek'
    Check-Position $s 11.25 0.3
    Assert-Check (Resolve-Operation ($s.TryPauseAsync()) ([bool])) 'pause'
    Start-Sleep -Milliseconds 400
    Assert-Check ($s.GetPlaybackInfo().PlaybackStatus -eq 'Paused') 'paused'
    Assert-Check (Resolve-Operation ($s.TryChangePlaybackPositionAsync(37250000)) ([bool])) 'paused seek'
    Check-Position $s 3.725 0.02
    Assert-Check (Resolve-Operation ($s.TryPlayAsync()) ([bool])) 'resume'
    Start-Sleep -Milliseconds 600
    Assert-Check ($s.GetPlaybackInfo().PlaybackStatus -eq 'Playing') 'playing again'
    Assert-Check (Resolve-Operation ($s.TrySkipNextAsync()) ([bool])) 'switch track'
    $s = Find-Track $trackB
    Start-Sleep -Milliseconds 400
    Assert-Check ($s.GetPlaybackInfo().Controls.IsPlaybackPositionEnabled) 'seek enabled on next track'
    Assert-Check (Resolve-Operation ($s.TryChangePlaybackPositionAsync(173300000)) ([bool])) 'next track seek'
    Check-Position $s 17.33 0.3
    Assert-Check (Resolve-Operation ($s.TrySkipPreviousAsync()) ([bool])) 'previous track'
    $s = Find-Track $trackA
    Assert-Check (Resolve-Operation ($s.TryStopAsync()) ([bool])) 'stop'
} finally {
    if (!$player.HasExited) {
        Start-Process -FilePath $exe -WorkingDirectory $dir -ArgumentList '/quiet','/exit' -WindowStyle Hidden
        if (!$player.WaitForExit(8000)) {throw 'Test player still running'}
        if ($player.ExitCode -ne 0) {throw "Test player exit $($player.ExitCode)"}
    }
}
# Only discard this run's private copy after a clean test and player exit.
$expected = Join-Path (Resolve-Path -LiteralPath $build).Path "test-$id"
$copy = Get-Item -LiteralPath $dir
if ($player.HasExited -and $copy.FullName -eq $expected -and
    !($copy.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    Remove-Item -LiteralPath $copy.FullName -Recurse -Force
}
