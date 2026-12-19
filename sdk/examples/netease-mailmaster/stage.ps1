#Requires -Version 5.1
param([string]$Cache = "$PSScriptRoot\..\..\..\target\nuget")

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.IO.Compression.FileSystem
$native = Join-Path $PSScriptRoot 'native'
$framework = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$compiler = Join-Path $framework 'csc.exe'
$wpf = Join-Path $framework 'WPF'
$dir = [IO.Directory]::CreateDirectory("$PSScriptRoot\..\..\..\target\examples\netease-mailmaster").FullName
$lib = [IO.Directory]::CreateDirectory("$dir\MailSeen").FullName
$Cache = [IO.Directory]::CreateDirectory($Cache).FullName

# Pin the entire dependency set. Extract only the named assembly after verifying the nupkg.
$notices = [Text.StringBuilder]::new([IO.File]::ReadAllText("$native\LICENSES.txt"))
foreach ($package in (Get-Content -Raw -Encoding UTF8 -LiteralPath "$native\packages.json" | ConvertFrom-Json)) {
    $id = $package.id.ToLowerInvariant()
    $version = $package.version
    $name = "$id.$version.nupkg"
    $file = Join-Path $Cache $name
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) {
        $url = "https://api.nuget.org/v3-flatcontainer/$id/$version/$name"
        $part = Join-Path $Cache ([IO.Path]::GetRandomFileName())
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $part
            if ((Get-FileHash -LiteralPath $part).Hash -ne $package.sha256) { throw "Invalid digest for $name" }
            Move-Item -LiteralPath $part -Destination $file
        } finally {
            if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part }
        }
    }
    if ((Get-FileHash -LiteralPath $file).Hash -ne $package.sha256) { throw "Invalid cached digest for $name" }
    $zip = [IO.Compression.ZipFile]::OpenRead($file)
    try {
        $entry = $zip.GetEntry($package.assembly)
        if (!$entry) { throw "Missing assembly in $name" }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $lib $entry.Name), $true)
        [void]$notices.AppendLine().AppendLine("https://www.nuget.org/packages/$($package.id)/$version")
        [void]$notices.AppendLine("NuGet package SHA-256  $($package.sha256)").AppendLine($package.assembly)
        foreach ($note in $zip.Entries) {
            if ($note.FullName -notmatch '^(LICENSE|THIRD-PARTY-NOTICES|NOTICE)') { continue }
            $reader = [IO.StreamReader]::new($note.Open())
            try { [void]$notices.AppendLine($reader.ReadToEnd()) } finally { $reader.Dispose() }
        }
    } finally {
        $zip.Dispose()
    }
}
[IO.File]::WriteAllText("$lib\THIRD-PARTY-NOTICES.txt", $notices.ToString())

$opts = '/nologo', '/target:winexe', '/platform:x64', '/optimize+', '/codepage:65001'
& $compiler @opts "/out:$dir\MailReply.exe" "/r:$wpf\UIAutomationClient.dll" "/r:$wpf\UIAutomationTypes.dll" "/r:$wpf\WindowsBase.dll" "$native\MailReply.cs"
if ($LASTEXITCODE) { throw 'MailReply build failed' }
$libs = 'MailKit', 'MimeKit.Core', 'Microsoft.Bcl.AsyncInterfaces', 'System.Threading.Tasks.Extensions', 'System.Memory', 'System.Buffers' |
    ForEach-Object { "/r:$lib\$_.dll" }
& $compiler @opts "/out:$lib\MailSeen.exe" @libs "$native\MailSeen.cs"
if ($LASTEXITCODE) { throw 'MailSeen build failed' }
Copy-Item -Path "$PSScriptRoot\*.lua" -Destination $dir
Copy-Item -LiteralPath "$PSScriptRoot\icon.png" -Destination $dir
Write-Output $dir
