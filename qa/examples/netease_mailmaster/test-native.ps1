param([string]$LuaDll)
$ErrorActionPreference='Stop'
$root=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..\..')).Path
$base=Join-Path $root 'sdk\examples\netease-mailmaster'
$target=Join-Path $PSScriptRoot ([IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $target | Out-Null
try {
  $compiler=Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
  $wpf=Join-Path (Split-Path -Path $compiler) 'WPF'
  & $compiler /nologo /platform:x64 /codepage:65001 /main:ReplyTests "/out:$target\ReplyTests.exe" `
    "/r:$wpf\UIAutomationClient.dll" "/r:$wpf\UIAutomationTypes.dll" "/r:$wpf\WindowsBase.dll" `
    (Join-Path $base 'native\MailReply.cs') (Join-Path $PSScriptRoot 'ReplyTests.cs')
  if ($LASTEXITCODE) {throw 'Reply test compile failed'}
  & (Join-Path $target 'ReplyTests.exe')
  if ($LASTEXITCODE) {throw 'Reply test failed'}
  $lib=Join-Path $root 'target\examples\netease-mailmaster\MailSeen'
  Get-ChildItem -LiteralPath $lib -Filter '*.dll' | Copy-Item -Destination $target
  $libs=@('MailKit','MimeKit.Core','Microsoft.Bcl.AsyncInterfaces','System.Threading.Tasks.Extensions','System.Memory','System.Buffers') | ForEach-Object { "/r:$target\$_.dll" }
  & $compiler /nologo /platform:x64 /codepage:65001 /main:SeenTests "/out:$target\SeenTests.exe" @libs (Join-Path $base 'native\MailSeen.cs') (Join-Path $PSScriptRoot 'SeenTests.cs')
  if ($LASTEXITCODE) {throw 'Test compile failed'}
  & (Join-Path $target 'SeenTests.exe')
  if ($LASTEXITCODE) {throw 'IMAP test failed'}
  if ($LuaDll) {
    $pipe=Join-Path $target 'MailSeen'
    New-Item -ItemType Directory -Path $pipe | Out-Null
    Copy-Item -LiteralPath (Join-Path $target 'SeenTests.exe') -Destination (Join-Path $pipe 'MailSeen.exe')
    Push-Location -LiteralPath $root
    try { python -B -m qa.examples.netease_mailmaster.test_pipe $LuaDll $target } finally { Pop-Location }
    if ($LASTEXITCODE) {throw 'Child packet failed'}
  }
} finally {
  if ((Split-Path -LiteralPath (Resolve-Path -LiteralPath $target).Path) -eq $PSScriptRoot) {
    $child=Join-Path $target 'MailSeen'
    if (Test-Path -LiteralPath $child) {
      Remove-Item -LiteralPath (Join-Path $child 'MailSeen.exe') -ErrorAction SilentlyContinue
      Remove-Item -LiteralPath $child
    }
    Get-ChildItem -LiteralPath $target -File | Remove-Item
    Remove-Item -LiteralPath $target
  }
}
