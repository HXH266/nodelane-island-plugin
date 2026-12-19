#Requires -Version 5.1
param([string]$IconFile)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Keep the original Windows artwork on the user's machine.
if (!$IconFile) {
    foreach ($folder in @("$env:LOCALAPPDATA\Programs", $env:ProgramFiles, [Environment]::GetFolderPath('ProgramFilesX86'))) {
        if (!$folder) { continue }
        $path = Join-Path $folder 'FluxDown\app_icon.ico'
        if (Test-Path -LiteralPath $path -PathType Leaf) {
            $IconFile = $path
            break
        }
    }
}
if (!$IconFile) { throw 'FluxDown icon not found. Pass -IconFile <path to app_icon.ico>.' }

$source = [IO.File]::ReadAllBytes((Get-Item -LiteralPath $IconFile).FullName)
if ($source.Length -lt 6 -or [BitConverter]::ToUInt32($source, 0) -ne 65536) {
    throw 'Expected a Windows ICO file'
}
$count = [BitConverter]::ToUInt16($source, 4)
if (6 + 16 * $count -gt $source.Length) { throw 'Incomplete icon directory' }
for ($i = 0; $i -lt $count; $i++) {
    $offset = 6 + 16 * $i
    # An ICO directory uses zero for a dimension of 256 pixels.
    if ($source[$offset] -ne 0 -or $source[$offset + 1] -ne 0) { continue }
    $length = [BitConverter]::ToUInt32($source, $offset + 8)
    $start = [BitConverter]::ToUInt32($source, $offset + 12)
    if ($start + $length -gt $source.Length -or $length -lt 32) { throw 'Invalid PNG resource length' }
    if ([BitConverter]::ToString($source, $start, 8) -ne '89-50-4E-47-0D-0A-1A-0A') { continue }
    $dir = [IO.Directory]::CreateDirectory("$PSScriptRoot\..\..\..\target\examples\fluxdown").FullName
    Copy-Item -Path "$PSScriptRoot\*.lua" -Destination $dir
    [IO.File]::WriteAllBytes("$dir\icon.png", [byte[]]$source[$start..($start + $length - 1)])
    Write-Output $dir
    return
}
throw 'No original 256 px PNG in the selected ICO file'
