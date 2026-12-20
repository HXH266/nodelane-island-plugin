-- 只在偏好页点按后调用系统自带的 Windows PowerShell。仅用退出码传结果，不传通知正文。
local ffi = require "ffi"
local kernel = ffi.load("kernel32")
local M = { group = "Island.QQ.Test" }

local script = [=[
$ErrorActionPreference = 'Stop'
$repair = $%s

$manager = [Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]
function Get-Channel {
    $notifier = $manager::CreateToastNotifier('QQ')
    # 必须显式调 getter；PowerShell 读取 .Setting 时可能把异常吞成空值。
    try { $setting = $notifier.get_Setting() }
    catch {
        if ($_.Exception.GetBaseException().HResult -ne 0x80070490) { throw }
        $setting = 'Missing'
    }
    if ($setting -eq 'DisabledForApplication') { return 11 }
    if ($setting -eq 'DisabledForUser') { return 12 }
    if ($setting -eq 'DisabledByGroupPolicy') { return 13 }
    if ($setting -eq 'DisabledByManifest') { return 14 }
    # 发送者缺失时 API 不一定能返回禁用原因，仍尊重策略、用户总开关和 QQ 开关。
    $policy = '\Software\Policies\Microsoft\Windows\CurrentVersion\PushNotifications'
    foreach ($root in 'HKEY_CURRENT_USER','HKEY_LOCAL_MACHINE') {
        if ([Microsoft.Win32.Registry]::GetValue($root+$policy,'NoToastApplicationNotification',0) -eq 1) { return 13 }
    }
    $key = 'HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion'
    if ([Microsoft.Win32.Registry]::GetValue($key+'\PushNotifications','ToastEnabled',1) -eq 0) { return 12 }
    $key += '\Notifications\Settings\QQ'
    if ([Microsoft.Win32.Registry]::GetValue($key,'Enabled',1) -eq 0) { return 11 }
    if ([Microsoft.Win32.Registry]::GetValue($key,'ShowInActionCenter',1) -eq 0) { return 21 }
    if ($setting -eq 'Enabled') { return 10 }
    if ($setting -eq 'Missing') { return 17 }
    throw 'Unknown notification setting'
}

$state = Get-Channel
if ($state -ne 17) { exit $state }

# 只有发送者缺失需要修复时才核对 QQ 应用标识。开发模式可能隔离 LOCALAPPDATA，
# shell:AppsFolder 需使用真实用户配置才能解析开始菜单中的 QQ。
$shellFolders = 'HKCU:/Software/Microsoft/Windows/CurrentVersion/Explorer/User Shell Folders'
try {
    $realLocal = [Environment]::ExpandEnvironmentVariables(
        (Get-ItemProperty -LiteralPath $shellFolders -ErrorAction Stop).'Local AppData')
    if ($realLocal -and (Test-Path -LiteralPath $realLocal -PathType Container)) {
        $env:LOCALAPPDATA = $realLocal
    }
} catch {}
$app = (New-Object -ComObject Shell.Application).NameSpace('shell:AppsFolder').ParseName('QQ')
if (!$app -or $app.ExtendedProperty('System.AppUserModel.ID') -cne 'QQ') { exit 15 }
$exe = $app.ExtendedProperty('System.Link.TargetParsingPath')
if ($exe -notmatch '^[A-Z]:\\.*\\QQ\.exe$' -or !(Test-Path -LiteralPath $exe -PathType Leaf)) { exit 15 }
$signature = Get-AuthenticodeSignature -LiteralPath $exe
if ($signature.Status -ne 'Valid' -or
    $signature.SignerCertificate.GetNameInfo('SimpleName',$false) -ne 'Tencent Technology (Shenzhen) Company Limited') { exit 16 }
if (!$repair) { exit 17 }

# 仅初始化 QQ，随机标签区分并发测试；即使关闭页面中断清理，也会自动过期。
$xml = [Windows.Data.Xml.Dom.XmlDocument,Windows.Data.Xml.Dom.XmlDocument,ContentType=WindowsRuntime]::new()
$xml.LoadXml('<toast><visual><binding template=''ToastGeneric''><text>Island · QQ 通知通道测试</text><text>本机诊断，不是聊天消息。</text></binding></visual><audio silent=''true''/></toast>')
$toast = [Windows.UI.Notifications.ToastNotification,Windows.UI.Notifications,ContentType=WindowsRuntime]::new($xml)
$toast.Group = '%s'
$toast.Tag = 'probe-' + [guid]::NewGuid().ToString('N').Substring(0,10)
$toast.SuppressPopup = $true
$toast.ExpirationTime = [DateTimeOffset]::Now.AddSeconds(30)
$state = Get-Channel
if ($state -ne 17) { exit $state }
try {
    $manager::CreateToastNotifier('QQ').Show($toast)
    # Show 可能早于通知入列返回；只核对本次标签，不读取消息内容。
    $seen = $false
    for ($i = 0; $i -lt 10 -and !$seen; $i++) {
        if ($i) { Start-Sleep -Milliseconds 100 }
        foreach ($item in $manager::History.GetHistory('QQ')) {
            if ($item.Group -ceq $toast.Group -and $item.Tag -ceq $toast.Tag) { $seen = $true; break }
        }
    }
    $state = Get-Channel
    if ($state -eq 10) { $state = if ($seen) { 18 } else { 22 } }
    elseif ($state -eq 17) { $state = 19 }
} catch { $state = 19 }
finally {
    try { $manager::History.Remove($toast.Tag, $toast.Group, 'QQ') }
    catch { $state = 20 }
}
exit $state
]=]

ffi.cdef [[
  typedef struct {
    uint32_t size; uint16_t *reserved, *desktop, *title; uint32_t x, y, w, h, cols, rows, fill, flags;
    uint16_t show, nreserved; uint8_t *data; void *input, *output, *error;
  } QQStartup;
  typedef struct { void *process, *thread; uint32_t pid, tid; } QQProcess;
  uint32_t __stdcall GetSystemDirectoryW(uint16_t *, uint32_t);
  int __stdcall MultiByteToWideChar(uint32_t, uint32_t, const char *, int, uint16_t *, int);
  int __stdcall CreateProcessW(const uint16_t *, uint16_t *, void *, void *, int, uint32_t, void *,
                              const uint16_t *, QQStartup *, QQProcess *);
  int __stdcall GetExitCodeProcess(void *, uint32_t *);
  int __stdcall TerminateProcess(void *, uint32_t);
  int __stdcall CloseHandle(void *);
]]

function M.start(repair, done)
  -- 固定系统路径和脚本，只填布尔值和插件自己的组名。进程退出唤醒消息泵，不阻塞 QQ 消息。
  local exe = ffi.new("uint16_t[512]")
  local n = kernel.GetSystemDirectoryW(exe, 260)
  if n == 0 or n >= 260 then return end
  local suffix = [[\WindowsPowerShell\v1.0\powershell.exe]]
  for i = 1, #suffix do exe[n + i - 1] = suffix:byte(i) end
  local cmd = 'powershell.exe -NoLogo -NoProfile -NonInteractive -Command "' ..
    script:format(tostring(repair), M.group) .. '"'
  local args = ffi.new("uint16_t[?]", #cmd + 1)
  if kernel.MultiByteToWideChar(65001, 8, cmd, #cmd, args, #cmd) == 0 then return end
  local si, pi = ffi.new("QQStartup"), ffi.new("QQProcess")
  si.size = ffi.sizeof(si)
  if kernel.CreateProcessW(exe, args, nil, nil, 0, 0x08000000, nil, nil, si, pi) == 0 then return end
  kernel.CloseHandle(pi.thread)
  local process, wait, timer = pi.process
  local function finish(code)
    if not process then return end
    if wait then wait:cancel() end
    if timer then timer:cancel() end
    if not code or code == "timeout" then kernel.TerminateProcess(process, 1) end
    kernel.CloseHandle(process)
    process = nil
    if code then done(code) end
  end
  local ok = pcall(function()
    wait = island.wait(tonumber(ffi.cast("intptr_t", process)), function()
      local code = ffi.new("uint32_t[1]")
      finish(kernel.GetExitCodeProcess(process, code) ~= 0 and tonumber(code[0]) or 1)
    end)
    timer = island.after(15000, function() finish("timeout") end)
  end)
  if not ok then finish(); return end
  return function() finish() end
end

return M
