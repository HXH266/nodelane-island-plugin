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
# 插件各自携带直接依赖的模块；其余模块供其他插件自行选用。
$modules = [ordered]@{
    battery = @('power')
    bilibili = @('bilibili')
    clock = @()
    devices = @('devices')
    ime = @('ime')
    mail = @('mail', 'clipboard')
    media = @('media', 'json')
    network = @('network')
    nodeseek = @('json', 'nodeseek')
    notes = @()
    privacy = @()
    qq = @()
    quota = @('json', 'quota')
    resources = @('resources')
    stocks = @('json')
    timer = @()
    translate = @('clipboard', 'json', 'selection', 'utf8')
    weather = @('json', 'location')
    wechat = @('wechat')
}

if (!$Only) { $Only = $modules.Keys }
foreach ($id in $Only) {
    if ($id -cnotin $modules.Keys) { throw "未知插件：$id" }
}
$flags = $env:CARGO_ENCODED_RUSTFLAGS
$link = $env:_LINK_
Push-Location -LiteralPath $root
try {
    # 防止 DLL 泄露本机源码和调试文件路径。
    $env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$env:USERPROFILE=/build", "--remap-path-prefix=$root=/plugins") -join [char]31
    $env:_LINK_ = "$link /PDBALTPATH:%_PDB%"
    cargo build --workspace --release --locked --target-dir $target --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE) { throw '原生模块构建失败' }
    [void][IO.Directory]::CreateDirectory($output)
    foreach ($id in $Only) {
        $dir = Join-Path $stage $id
        # 源码和安装目录共用 @icon 相对路径，运行包只带所需素材，不带展示截图。
        [void][IO.Directory]::CreateDirectory("$dir\$id.store")
        if (Test-Path -LiteralPath "plugins\$id\init.lua" -PathType Leaf) {
            # 目录插件只收集入口同级的 Lua 源文件，资源和原生模块仍按清单装配。
            Copy-Item -Path "plugins\$id\*.lua" -Destination $dir
        } else {
            Copy-Item -LiteralPath "plugins\$id.lua" -Destination "$dir\init.lua"
        }
        Copy-Item -LiteralPath "plugins\$id.store\icon.png" -Destination "$dir\$id.store"
        if ($id -eq 'qq') {
            Copy-Item -LiteralPath "plugins\qq.store\mail.png" -Destination "$dir\qq.store"
        }
        if ($id -eq 'mail') {
            foreach ($logo in 'qq', 'netease', 'exmail', 'gmail', 'icloud') {
                Copy-Item -LiteralPath "plugins\mail.store\$logo.png" -Destination "$dir\mail.store"
            }
        }
        if ($id -eq 'media') {
            Copy-Item -LiteralPath "plugins\media.store\coast.jpg", "plugins\media.store\NOTICE.txt" -Destination "$dir\media.store"
        }
        if ($id -eq 'quota') {
            Copy-Item -LiteralPath "plugins\quota.store\logos" -Destination "$dir\quota.store" -Recurse
        }
        if ($id -in 'wechat', 'translate', 'devices') {
            Copy-Item -LiteralPath "plugins\$id.store\NOTICE.txt" -Destination "$dir\$id.store"
        }
        Copy-Item -LiteralPath "plugins\$id.store" -Destination "$dir.store" -Recurse
        foreach ($name in $modules[$id]) {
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
