#Requires -Version 5.1
param(
    [string]$Key,
    [string[]]$Only,
    [string]$Cli = "$PSScriptRoot\..\..\island\target\release\island-cli.exe"
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$sign = @()
if ($Key) { $sign = '--key', (Get-Item -LiteralPath $Key).FullName }
$Cli = (Get-Item -LiteralPath $Cli).FullName
$root = (Get-Item "$PSScriptRoot\..").FullName
$target = Join-Path $root 'target'
$output = Join-Path $target 'packages'
$stage = Join-Path $target ([guid]::NewGuid().ToString('N'))
$plugins = [ordered]@{}
foreach ($folder in Get-ChildItem -LiteralPath "$root\plugins") {
    $id = $folder.Name
    if (!$folder.PSIsContainer -or $id.Length -gt 64 -or $id -cnotmatch '^[a-z0-9]+(-[a-z0-9]+)*$') {
        throw "plugins 下只能放插件 ID 目录：$id"
    }
    if ($Only -and $id -cnotin $Only) { continue }
    $src = $folder.FullName
    $build = Get-Content -LiteralPath "$src\build.json" -Raw -Encoding UTF8 | ConvertFrom-Json
    # 禁止把字符串 "false" 当成真值，开发插件只能用 -Only 显式选中。
    if ($build.release -isnot [bool] -or $build.modules -isnot [array]) {
        throw "$id/build.json 需要布尔值 release 和数组 modules"
    }
    if (!$Only -and !$build.release) { continue }
    $entry = Get-Content -LiteralPath "$src\init.lua" -Raw -Encoding UTF8
    if ($entry -cnotmatch '(?m)^@id[ \t]+(\S+)' -or $Matches[1] -cne $id) {
        throw "$id 目录名与入口 @id 不符"
    }
    foreach ($name in $build.modules) {
        if ($name -isnot [string] -or $name -cnotmatch '^[a-z0-9_]+$' -or
            !(Test-Path -LiteralPath "$root\libs\island-$name\Cargo.toml" -PathType Leaf)) {
            throw "$id 的原生模块无效：$name"
        }
    }
    $plugins[$id] = $build
}
foreach ($id in $Only) {
    if ($id -cnotin $plugins.Keys) { throw "未知插件：$id" }
}
$flags = $env:CARGO_ENCODED_RUSTFLAGS
$link = $env:_LINK_
Push-Location -LiteralPath $root
try {
    # 防止 DLL 泄露本机源码和调试文件路径。
    $env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$env:USERPROFILE=/build", "--remap-path-prefix=$root=/plugins") -join [char]31
    $env:_LINK_ = "$link /PDBALTPATH:%_PDB%"
    $modules = $plugins.Values | ForEach-Object { $_.modules } | Sort-Object -Unique
    if ($modules) {
        $crates = foreach ($name in $modules) { '-p'; "island-$name" }
        cargo build @crates --release --locked --target-dir $target --target x86_64-pc-windows-msvc
        if ($LASTEXITCODE) { throw '原生模块构建失败' }
    }
    [void][IO.Directory]::CreateDirectory($output)
    foreach ($id in $plugins.Keys) {
        $src = "$root\plugins\$id"
        $dir = Join-Path $stage $id
        [void][IO.Directory]::CreateDirectory($dir)
        Get-ChildItem -LiteralPath $src -File -Filter '*.lua' | Copy-Item -Destination $dir
        # 运行时仍按 <id>.store/ 寻址；商店资料由 CLI 从插件目录旁读取。
        if (Test-Path -LiteralPath "$src\assets" -PathType Container) {
            foreach ($asset in Get-ChildItem -LiteralPath "$src\assets" -Recurse -Force) {
                if ($asset.Attributes -band [IO.FileAttributes]::ReparsePoint -or
                    (!$asset.PSIsContainer -and $asset.Name -notmatch '^(NOTICE\.txt|.+\.(png|jpe?g))$')) {
                    throw "不允许随包携带此资源：$($asset.FullName)"
                }
            }
            Copy-Item -LiteralPath "$src\assets" -Destination "$dir\$id.store" -Recurse
        }
        if ($plugins[$id].release) {
            [void][IO.Directory]::CreateDirectory("$dir.store")
            Copy-Item -LiteralPath "$src\assets\icon.png", "$src\store\screenshots.json" -Destination "$dir.store"
            if (Test-Path -LiteralPath "$src\store\README.md" -PathType Leaf) {
                Copy-Item -LiteralPath "$src\store\README.md" -Destination "$dir.store"
            }
        }
        foreach ($name in $plugins[$id].modules) {
            [void][IO.Directory]::CreateDirectory("$dir\island")
            Copy-Item -LiteralPath "$target\x86_64-pc-windows-msvc\release\island_$name.dll" -Destination "$dir\island\$name.dll"
        }
        $file = "$stage\$id.island"
        & $Cli pack $dir @sign --output $file
        if ($LASTEXITCODE) { throw "$id 打包失败" }
        $filename = & $Cli verify $file
        if ($LASTEXITCODE -or $filename -notmatch "^$id-\d+\.\d+\.\d+\.island$") { throw "$id 校验失败" }
        Move-Item -LiteralPath $file -Destination "$output\$filename" -Force
        Write-Output "$output\$filename"
    }
} finally {
    Pop-Location
    $env:CARGO_ENCODED_RUSTFLAGS = $flags
    $env:_LINK_ = $link
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
