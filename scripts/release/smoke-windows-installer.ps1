# Installs Ratspeak Core's Windows setup on a clean runner, checks what it
# leaves, smoke-tests the installed host, and uninstalls it.
param(
  [Parameter(Mandatory = $true)][string]$Setup,
  [Parameter(Mandatory = $true)][string]$ExpectedVersion,
  [Parameter(Mandatory = $true)][string]$SmokeHost
)
$ErrorActionPreference = "Stop"
$Folder = Join-Path $env:LOCALAPPDATA "Ratspeak Core"
$DataDir = Join-Path $env:APPDATA "org.ratspeak.desktop"
$Marker = Join-Path $DataDir "kept-marker"
$Run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"

function Fail($message) { Write-Error $message; exit 1 }
function Wait-Run($file, $arguments) {
  $process = Start-Process -FilePath $file -ArgumentList $arguments -Wait -PassThru
  if ($process.ExitCode -ne 0) { Fail "$file $arguments exited $($process.ExitCode)" }
}

# The profile Ratspeak Core serves must survive the install and the uninstall.
New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
Set-Content -Path $Marker -Value "kept"

Wait-Run $Setup "/S"

foreach ($file in @("ratspeak-core.exe", "ratspeakd.exe", "ratspeakctl.exe")) {
  if (-not (Test-Path (Join-Path $Folder $file))) { Fail "missing $file" }
}
if (Test-Path (Join-Path $Folder "ratspeak.exe")) { Fail "Ratspeak Core's setup installed ratspeak.exe: Ratspeak is its own download" }
# Ratspeak finds Ratspeak Core through App Paths.
$appPath = Get-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\ratspeak-core.exe" -ErrorAction SilentlyContinue
if (-not $appPath) { Fail "Ratspeak Core wrote no App Paths entry" }
$uninstall = Get-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Ratspeak Core" -ErrorAction SilentlyContinue
if (-not $uninstall -or $uninstall.DisplayVersion -ne $ExpectedVersion) {
  Fail "Ratspeak Core's uninstall entry is not version $ExpectedVersion"
}
# A tray app: a silent install leaves no Desktop shortcut.
$shortcut = Join-Path ([Environment]::GetFolderPath("Desktop")) "Ratspeak Core.lnk"
if (Test-Path $shortcut) { Fail "setup left $shortcut" }

& bash $SmokeHost (Join-Path $Folder "ratspeakd.exe") (Join-Path $Folder "ratspeakctl.exe")
if ($LASTEXITCODE -ne 0) { Fail "the installed host failed its smoke test" }

# Start at login's Run value; the uninstaller removes it.
New-ItemProperty -Path $Run -Name "Ratspeak Core" -Value "`"$Folder\ratspeak-core.exe`" --background" -Force | Out-Null
# _?= runs the uninstaller in place, so Wait covers the whole uninstall.
Wait-Run (Join-Path $Folder "uninstall.exe") "/S _?=$Folder"
foreach ($file in @("ratspeak-core.exe", "ratspeakd.exe")) {
  if (Test-Path (Join-Path $Folder $file)) { Fail "uninstall left $file" }
}
if ((Get-ItemProperty -Path $Run -Name "Ratspeak Core" -ErrorAction SilentlyContinue)) { Fail "uninstall left the Run value" }
if (Get-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\ratspeak-core.exe" -ErrorAction SilentlyContinue) {
  Fail "uninstall left the App Paths entry"
}
if (-not (Test-Path $Marker)) { Fail "the uninstaller deleted the profile" }
Remove-Item -Recurse -Force $DataDir
Write-Output "Ratspeak Core setup: installed, smoke-tested and uninstalled"
