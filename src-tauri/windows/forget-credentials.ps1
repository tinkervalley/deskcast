# Deletes the current user's Windows Credential Manager entries whose names start with any of the
# given prefixes. The uninstaller runs it when the user ticks "Also delete my settings and saved
# pairings": deskcast-cast: (cast pairings) and deskcast: (the mirror sender's pairings).
# Prints one line per prefix (counts, never the entries themselves). The exit code says what is left
# (see Get-ExitCode), so the uninstaller can tell the user: entries it couldn't delete, or, when the
# uninstall runs as another account than the one signed in, that the signed-in user's data stayed.
# Tests dot-source this file (tests/installer/forget-credentials.tests.ps1) and pass a fake -Native.
#   forget-credentials.ps1 -AppId com.tinkervalley.deskcast deskcast-cast: deskcast:
[CmdletBinding(PositionalBinding = $false)]
param([string]$AppId = 'com.tinkervalley.deskcast', [Parameter(ValueFromRemainingArguments = $true)][string[]]$Prefix)

$ERROR_NOT_FOUND = 1168

# Credential Manager through advapi32. Enumerate returns @{ Error; Items = @(@{ Target; Type }) },
# Delete returns the Win32 error (0 when it worked).
function New-NativeCredentials {
  Add-Type -Namespace OapUninstall -Name Cred -MemberDefinition @'
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CredEnumerateW(string filter, int flags, out int count, out IntPtr credentials);
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CredDeleteW(string target, int type, int flags);
[DllImport("advapi32.dll")]
public static extern void CredFree(IntPtr buffer);
'@
  $native = New-Object psobject
  $native | Add-Member ScriptMethod Enumerate {
    param([string]$Filter)
    $M = [Runtime.InteropServices.Marshal]
    $count = 0
    $list = [IntPtr]::Zero
    if (-not [OapUninstall.Cred]::CredEnumerateW($Filter, 0, [ref]$count, [ref]$list)) {
      return @{ Error = $M::GetLastWin32Error(); Items = @() }
    }
    try {
      $items = for ($i = 0; $i -lt $count; $i++) {
        $cred = $M::ReadIntPtr($list, $i * [IntPtr]::Size)
        # CREDENTIALW: DWORD Flags, DWORD Type, LPWSTR TargetName, ...
        @{ Type = $M::ReadInt32($cred, 4); Target = $M::PtrToStringUni($M::ReadIntPtr($cred, 8)) }
      }
      return @{ Error = 0; Items = @($items) }
    } finally {
      [OapUninstall.Cred]::CredFree($list)
    }
  }
  $native | Add-Member ScriptMethod Delete {
    param([string]$Target, [int]$Type)
    if ([OapUninstall.Cred]::CredDeleteW($Target, $Type, 0)) { return 0 }
    return [Runtime.InteropServices.Marshal]::GetLastWin32Error()
  }
  return $native
}

# Deletes every entry under each prefix. "Not found" (nothing saved, or already gone) is not a failure.
# Returns @{ Lines; Failed }: Lines for the log, Failed true when anything was left behind.
function Remove-SavedCredentials {
  param([string[]]$Prefix, $Native)
  $lines = @()
  $failed = $false
  foreach ($p in $Prefix) {
    # The filter's * matches only after the whole prefix, so "deskcast:*" never matches "deskcast-cast:...".
    $found = $Native.Enumerate("$p*")
    if ($found.Error -ne 0 -and $found.Error -ne $ERROR_NOT_FOUND) {
      $lines += "$p couldn't list the saved entries (error $($found.Error))"
      $failed = $true
      continue
    }
    $deleted = 0
    $left = 0
    foreach ($item in $found.Items) {
      if (-not $item.Target.StartsWith($p)) { continue }
      $err = $Native.Delete($item.Target, $item.Type)
      if ($err -eq 0 -or $err -eq $ERROR_NOT_FOUND) { $deleted++ } else { $left++ }
    }
    if ($left -gt 0) {
      $lines += "$p deleted $deleted, couldn't delete $left"
      $failed = $true
    } else {
      $lines += "$p deleted $deleted"
    }
  }
  return @{ Lines = $lines; Failed = $failed }
}

# The account signed in at this desktop: the owner of Explorer in this process's session. An
# uninstall a standard user started and an administrator approved runs as the administrator, and
# Credential Manager and %APPDATA% are per account. $null when there is no Explorer to ask.
function Get-DesktopUser {
  try {
    $session = (Get-Process -Id $PID).SessionId
    $explorer = Get-CimInstance Win32_Process -Filter "Name='explorer.exe'" | Where-Object { $_.SessionId -eq $session } | Select-Object -First 1
    if (-not $explorer) { return $null }
    $owner = Invoke-CimMethod -InputObject $explorer -MethodName GetOwner
    if ($owner.ReturnValue -ne 0) { return $null }
    return "$($owner.Domain)\$($owner.User)"
  } catch {
    return $null
  }
}

# '' when the cleanup acted for the signed-in user. Otherwise, a notice naming the account it acted
# for (the one that approved the uninstall) and saying the signed-in user's data stayed. When the
# signed-in account can't be found, the notice names the account it acted for and says other accounts'
# data may remain: it can't be told apart from an uninstall approved by another account.
function Get-AccountNotice {
  param([string]$Running, [string]$Desktop, [string]$AppId)
  if (-not $Desktop) {
    return "Removed the settings and saved pairings of $Running, the account running this uninstall. " +
      "The account signed in couldn't be identified, so other accounts' settings and saved pairings may remain. " +
      "To remove them, sign in as that account and delete the deskcast entries in Control Panel > " +
      "Credential Manager > Windows Credentials and the $AppId folders in %APPDATA% and %LOCALAPPDATA%."
  }
  if ($Desktop -eq $Running) { return '' }  # -eq ignores case
  return "Removed the settings and saved pairings of $Running, the account that approved this uninstall. " +
    "$Desktop's settings and saved pairings were not removed. To remove them, sign in as $Desktop and delete " +
    "the deskcast entries in Control Panel > Credential Manager > Windows Credentials and the $AppId " +
    "folders in %APPDATA% and %LOCALAPPDATA%."
}

# 0 everything went; bit 1: some entries are left; bit 2: the cleanup acted for another account than
# the signed-in one, or the signed-in account couldn't be identified (Get-AccountNotice says which).
function Get-ExitCode {
  param([bool]$Failed, [string]$Notice)
  return ([int]$Failed) + 2 * [int][bool]$Notice
}

if ($MyInvocation.InvocationName -ne '.') {
  $result = Remove-SavedCredentials -Prefix $Prefix -Native (New-NativeCredentials)
  $running = [Security.Principal.WindowsIdentity]::GetCurrent().Name
  $notice = Get-AccountNotice -Running $running -Desktop (Get-DesktopUser) -AppId $AppId
  if ($notice) { $notice }
  $result.Lines
  if ($result.Failed) { "Remove the rest in Control Panel > Credential Manager > Windows Credentials (entries named deskcast)." }
  exit (Get-ExitCode -Failed $result.Failed -Notice $notice)
}
