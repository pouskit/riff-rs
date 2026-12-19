# Opens a riff-app scene to watch it (isolated from your data, closes by itself).
#   .\scripts\scenes\show-scene.ps1 -Scene e
#   .\scripts\scenes\show-scene.ps1 -Scene b -Lyrics scene-arabic.lrc
# Requires: node scripts/scenes/fixture.mjs <folder> (default ..\fixture-scenes) and cargo build --release.
# Without --scene-seconds the application closes at once: this script sets it.
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$Scene,
  [int]$Seconds = 90,
  [string]$Exe = (Join-Path $PSScriptRoot '..\..\target\release\corrode-music.exe'),
  [string]$Fixture = (Join-Path $PSScriptRoot '..\..\..\fixture-scenes'),
  # Lyrics file of the fixture folder.
  [string]$Lyrics = 'scene-bench.lrc'
)
$ErrorActionPreference = 'Stop'
$run = Join-Path $Fixture "..\scene-run\$Scene"
if (Test-Path $run) { Remove-Item -Recurse -Force $run -Confirm:$false }
$local = Join-Path $run 'local'
$dataDir = Join-Path $local 'Riff (natif)'
New-Item -ItemType Directory -Force (Join-Path $dataDir 'lyrics'), (Join-Path $run 'roaming') | Out-Null
$utf8 = New-Object System.Text.UTF8Encoding($false)
# Same lyrics cache key as measure-scene.ps1.
$hash = [System.Security.Cryptography.SHA1]::Create().ComputeHash($utf8.GetBytes("riff bench$([char]0)scene bench"))
$key = (-join ($hash | ForEach-Object { $_.ToString('x2') })).Substring(0, 16)
Copy-Item (Join-Path $Fixture $Lyrics) (Join-Path $dataDir "lyrics\$key.lrc")
[System.IO.File]::WriteAllText((Join-Path $dataDir 'window-state.json'), '{"bounds":{"x":40,"y":40,"width":1280,"height":800},"isMaximized":false,"isFullScreen":false}', $utf8)
# Environment variables restored at the end of the script, even on error.
$oldLocal = $env:LOCALAPPDATA
$oldRoaming = $env:APPDATA
try {
  $env:LOCALAPPDATA = $local
  $env:APPDATA = Join-Path $run 'roaming'
  $mp3 = (Resolve-Path (Join-Path $Fixture 'scene-bench.mp3')).Path
  $log = Join-Path $run 'frames.csv'
  $p = Start-Process -FilePath (Resolve-Path $Exe).Path -ArgumentList '--scene', $Scene, '--scene-file', "`"$mp3`"", '--scene-log', "`"$log`"", '--scene-seconds', $Seconds -PassThru -RedirectStandardError (Join-Path $run 'stderr.txt') -RedirectStandardOutput (Join-Path $run 'stdout.txt')
  Write-Host "scene $Scene started (PID $($p.Id)), closing automatically in $Seconds s. Error log: $(Join-Path $run 'stderr.txt')"
} finally {
  $env:LOCALAPPDATA = $oldLocal
  $env:APPDATA = $oldRoaming
}
