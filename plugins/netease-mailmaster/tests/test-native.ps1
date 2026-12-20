param([string]$LuaDll)
$ErrorActionPreference='Stop'
$root=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..\..')).Path
$base=Split-Path -Parent $PSScriptRoot
$target=Join-Path "$base\target" ([IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $target | Out-Null
try {
  $compiler=Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
  $wpf=Join-Path (Split-Path -Path $compiler) 'WPF'
  & $compiler /nologo /platform:x64 /codepage:65001 /main:ReplyTests "/out:$target\ReplyTests.exe" `
    "/r:$wpf\UIAutomationClient.dll" "/r:$wpf\UIAutomationTypes.dll" "/r:$wpf\WindowsBase.dll" `
    (Join-Path $base 'helpers\MailReply.cs') (Join-Path $PSScriptRoot 'ReplyTests.cs')
  if ($LASTEXITCODE) {throw 'Reply test compile failed'}
  & (Join-Path $target 'ReplyTests.exe')
  if ($LASTEXITCODE) {throw 'Reply test failed'}
  $lib=Join-Path $base 'target\dev\netease-mailmaster\helpers'
  Get-ChildItem -LiteralPath $lib -Filter '*.dll' | Copy-Item -Destination $target
  $libs=Get-ChildItem -LiteralPath $target -Filter '*.dll' | ForEach-Object { "/r:$($_.FullName)" }
  & $compiler /nologo /platform:x64 /codepage:65001 /main:SeenTests "/out:$target\SeenTests.exe" @libs (Join-Path $base 'helpers\MailSeen.cs') (Join-Path $PSScriptRoot 'SeenTests.cs')
  if ($LASTEXITCODE) {throw 'Test compile failed'}
  & (Join-Path $target 'SeenTests.exe')
  if ($LASTEXITCODE) {throw 'IMAP test failed'}
  if ($LuaDll) {
    $pipe=Join-Path $target 'helpers'
    New-Item -ItemType Directory -Path $pipe | Out-Null
    Copy-Item -LiteralPath (Join-Path $target 'SeenTests.exe') -Destination (Join-Path $pipe 'MailSeen.exe')
    Push-Location -LiteralPath $root
    try { python -B -m plugins.netease-mailmaster.tests.test_pipe $LuaDll $target } finally { Pop-Location }
    if ($LASTEXITCODE) {throw 'Child packet failed'}
  }
} finally {
  if ((Split-Path -LiteralPath (Resolve-Path -LiteralPath $target).Path) -eq "$base\target") {
    Remove-Item -LiteralPath $target -Recurse -Force
  }
}
