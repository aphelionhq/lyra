# Run after extracting Lyra to its final location. No administrator rights needed.
$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'Lyra.exe'
if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Lyra.exe not found' }
foreach ($scheme in 'lyra', 'ytmd') {
    $key = "HKCU:\Software\Classes\$scheme"
    $command = "$key\shell\open\command"
    New-Item -Path $key -Force | Out-Null
    Set-Item -Path $key -Value "URL:$scheme Protocol"
    New-ItemProperty -Path $key -Name 'URL Protocol' -Value '' -Force | Out-Null
    New-Item -Path $command -Force | Out-Null
    Set-Item -Path $command -Value ('"' + $exe + '" "%1"')
}
