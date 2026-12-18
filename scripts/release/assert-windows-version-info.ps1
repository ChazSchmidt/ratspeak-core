# Each host binary names itself in its file properties, as Task Manager and
# firewall prompts show it: description, Ratspeak Core, Ratspeak LLC, version.
param(
  [Parameter(Mandatory = $true)][string]$ExpectedVersion,
  [Parameter(Mandatory = $true, ValueFromRemainingArguments = $true)][string[]]$Binaries
)
$ErrorActionPreference = "Stop"
$Descriptions = @{ "ratspeakd" = "Ratspeak Core Host"; "ratspeakctl" = "Ratspeak Core Control" }
$Numeric = ($ExpectedVersion -split '[-+]')[0]

foreach ($binary in $Binaries) {
  if (-not (Test-Path $binary)) { throw "missing $binary" }
  $info = (Get-Item $binary).VersionInfo
  $name = [IO.Path]::GetFileNameWithoutExtension($info.OriginalFilename)
  if (-not $Descriptions.ContainsKey($name)) { throw "$binary carries no known OriginalFilename ($($info.OriginalFilename))" }
  $expected = [ordered]@{
    FileDescription = $Descriptions[$name]
    ProductName = "Ratspeak Core"
    CompanyName = "Ratspeak LLC"
    FileVersion = $ExpectedVersion
    ProductVersion = $ExpectedVersion
  }
  foreach ($field in $expected.Keys) {
    if ($info.$field -ne $expected[$field]) { throw "$binary has $field '$($info.$field)', expected '$($expected[$field])'" }
  }
  $parts = "$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart)"
  if ($parts -ne $Numeric) { throw "$binary has file version $parts, expected $Numeric" }
  Write-Output "$binary is $($info.FileDescription) $($info.ProductVersion) by $($info.CompanyName)"
}
