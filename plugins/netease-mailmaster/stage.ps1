#Requires -Version 5.1
param([string]$Cache = "$PSScriptRoot\target\nuget")

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.IO.Compression.FileSystem
$framework = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$compiler = Join-Path $framework 'csc.exe'
$wpf = Join-Path $framework 'WPF'
$plugin = Split-Path -Leaf $PSScriptRoot
$source = "$PSScriptRoot\helpers"
$icon = "$PSScriptRoot\assets\icon.png"
$lua = Get-ChildItem -LiteralPath $PSScriptRoot -File -Filter '*.lua'
# 图标、脚本和许可文本都随包签入，拒绝指向插件目录外的链接。
$inputs = Get-Item -LiteralPath $source, "$PSScriptRoot\assets", $icon
foreach ($file in $inputs + $lua + (Get-ChildItem -LiteralPath $source -Force)) {
    if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Invalid input: $file" }
}
$dir = "$PSScriptRoot\target\dev\$plugin"
$lib = [IO.Directory]::CreateDirectory("$dir\helpers").FullName
$Cache = (New-Item -ItemType Directory -Force -Path $Cache).FullName
$build = Get-Content -LiteralPath "$PSScriptRoot\build.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$expected = @("$plugin.store/icon.png") + $lua.Name + $build.artifacts

# 只使用清单锁定的程序集，下载和命中缓存都需验摘要，不执行包内脚本。
$refs = @()
$notices = [Text.StringBuilder]::new([IO.File]::ReadAllText("$source\LICENSES.txt"))
foreach ($package in (Get-Content -Raw -Encoding UTF8 -LiteralPath "$source\packages.json" | ConvertFrom-Json)) {
    $id = $package.id.ToLowerInvariant()
    $version = $package.version
    if ($id -cnotmatch '^[a-z0-9][a-z0-9_.-]*$' -or $version -cnotmatch '^[0-9]+(\.[0-9]+){2}$' -or
        $package.assembly -cnotmatch '^lib/net[0-9]+/[a-zA-Z0-9_][a-zA-Z0-9_.-]*\.dll$' -or
        $package.assembly -match '/lua51\.dll$' -or
        $package.sha256 -notmatch '^[0-9a-f]{64}$') { throw "Invalid package: $id" }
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
        $refs += "/r:$lib\$($entry.Name)"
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
[IO.File]::WriteAllText("$lib\NOTICE.txt", $notices.ToString())

# 回复只用系统的窗口自动化接口，IMAP 依赖只交给已读同步程序。
$opts = '/nologo', '/target:winexe', '/platform:x64', '/optimize+', '/codepage:65001'
& $compiler @opts "/out:$lib\MailReply.exe" "/r:$wpf\UIAutomationClient.dll" "/r:$wpf\UIAutomationTypes.dll" "/r:$wpf\WindowsBase.dll" "$source\MailReply.cs"
if ($LASTEXITCODE) { throw 'MailReply build failed' }
& $compiler @opts "/out:$lib\MailSeen.exe" @refs "$source\MailSeen.cs"
if ($LASTEXITCODE) { throw 'MailSeen build failed' }

[void][IO.Directory]::CreateDirectory("$dir\$plugin.store")
Copy-Item -LiteralPath $icon -Destination "$dir\$plugin.store"
$lua | Copy-Item -Destination $dir
# CLI 会收录整个目录。发现多余文件时停止，避免签入上次构建的残留或删除本地文件。
$files = Get-ChildItem -LiteralPath $dir -File -Recurse -Force | ForEach-Object { $_.FullName.Substring($dir.Length + 1).Replace('\', '/') }
if (Compare-Object $expected $files -CaseSensitive) { throw "Unexpected files in $dir" }
Write-Output $dir
