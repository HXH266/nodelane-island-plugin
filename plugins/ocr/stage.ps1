#Requires -Version 5.1
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.IO.Compression.FileSystem
$target = [IO.Directory]::CreateDirectory("$PSScriptRoot\target").FullName
$dir = "$target\dev\ocr"
$lib = [IO.Directory]::CreateDirectory("$dir\helpers").FullName
$sdk = 'onnxruntime-win-x64-1.32.0'
$zip = "$target\$sdk.zip"
$hash = 'aaa1d04fcf86bd31e84b90bc0cbde80e632bd0720dcc5d8ba05c4fe45c09d127'
if (!(Test-Path -LiteralPath $zip -PathType Leaf)) {
    curl.exe -fsSL --retry 2 -o "$zip.part" "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/$sdk.zip"
    if ($LASTEXITCODE -or (Get-FileHash -LiteralPath "$zip.part").Hash -ne $hash) { throw 'Invalid ONNX Runtime download' }
    Move-Item -LiteralPath "$zip.part" -Destination $zip
}
if ((Get-FileHash -LiteralPath $zip).Hash -ne $hash) { throw "Invalid digest: $zip" }

# 只提取编译所需的头文件，运行目录只带 x64 CPU 运行库和许可。
$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    [void][IO.Directory]::CreateDirectory("$target\include")
    foreach ($entry in $archive.Entries) {
        if ($entry.FullName -like "$sdk/include/*.h" -and $entry.Name -like 'onnxruntime*.h') {
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, "$target\include\$($entry.Name)", $true)
        }
    }
    [IO.Compression.ZipFileExtensions]::ExtractToFile($archive.GetEntry("$sdk/lib/onnxruntime.dll"), "$lib\onnxruntime.dll", $true)
    $notice = [Text.StringBuilder]::new("https://github.com/microsoft/onnxruntime/releases/tag/v1.32.0`r`n")
    foreach ($name in 'LICENSE', 'ThirdPartyNotices.txt') {
        $reader = [IO.StreamReader]::new($archive.GetEntry("$sdk/$name").Open())
        try { [void]$notice.AppendLine($reader.ReadToEnd()) } finally { $reader.Dispose() }
    }
    [IO.File]::WriteAllText("$lib\NOTICE.txt", $notice.ToString())
} finally {
    $archive.Dispose()
}

if ($env:VSCMD_ARG_TGT_ARCH -ne 'x64') {
    $installer = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer"
    $vs = & "$installer\vswhere.exe" -latest -prerelease -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'Visual Studio C++ x64 tools required' }
    $env:Path = "$installer;$env:Path"
    & "$vs\Common7\Tools\Launch-VsDevShell.ps1" -Arch amd64 -HostArch amd64 -SkipAutomaticLocation | Out-Host
}
Push-Location -LiteralPath $target
try {
    $src = "$PSScriptRoot\helpers"
    cl.exe /nologo /std:c++20 /utf-8 /EHsc /O2 /MT /W4 /DUNICODE /D_UNICODE /external:Iinclude /external:W0 `
        "$src\ocr_helper.cpp" "$src\capture.cpp" "$src\engine.cpp" "/Fe:$lib\ocr_helper.exe" `
        user32.lib gdi32.lib dwmapi.lib ole32.lib windowscodecs.lib winhttp.lib bcrypt.lib | Out-Host
    if ($LASTEXITCODE) { throw 'OCR helper build failed' }
} finally {
    Pop-Location
}
$root = (Get-Item "$PSScriptRoot\..\..").FullName
cargo build --manifest-path "$root\Cargo.toml" --locked --target-dir "$root\target" --release --target x86_64-pc-windows-msvc -p island-clipboard
if ($LASTEXITCODE) { throw 'Clipboard build failed' }
[void][IO.Directory]::CreateDirectory("$dir\island")
[void][IO.Directory]::CreateDirectory("$dir\ocr.store")
Copy-Item -LiteralPath "$root\target\x86_64-pc-windows-msvc\release\island_clipboard.dll" -Destination "$dir\island\clipboard.dll"
Copy-Item -LiteralPath "$PSScriptRoot\assets\icon.png" -Destination "$dir\ocr.store"
Get-ChildItem -LiteralPath $PSScriptRoot -File -Filter '*.lua' | Copy-Item -Destination $dir
Write-Output $dir
