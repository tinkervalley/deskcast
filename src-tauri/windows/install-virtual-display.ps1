param(
    [Parameter(Mandatory = $true)][string]$PackageDirectory,
    [switch]$SilentInstall
)

$ErrorActionPreference = 'Stop'
if ([Environment]::Is64BitOperatingSystem -and -not [Environment]::Is64BitProcess) {
    $powershell64 = Join-Path $env:WINDIR 'Sysnative/WindowsPowerShell/v1.0/powershell.exe'
    $scriptArguments = @('-PackageDirectory', $PackageDirectory)
    if ($SilentInstall) { $scriptArguments += '-SilentInstall' }
    & $powershell64 -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $PSCommandPath @scriptArguments
    exit $LASTEXITCODE
}

# The launcher may be PowerShell 7. Use the inbox modules for this Windows PowerShell process.
$inboxModules = "$PSHOME\Modules"
$env:PSModulePath = $inboxModules
Import-Module -Name "$inboxModules\Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1" -ErrorAction Stop

$hardwareId = 'Root\MttVDD'
$inf = Join-Path $PackageDirectory 'MttVDD.inf'
$catalog = Get-AuthenticodeSignature -FilePath (Join-Path $PackageDirectory 'mttvdd.cat')
if ($catalog.Status -ne 'Valid' -or $catalog.SignerCertificate.Subject -notmatch 'CN=SignPath Foundation(?:,|$)') {
    throw "Windows could not validate the virtual display driver signature: $($catalog.Status)."
}

# This device and its settings can also belong to another application.
$configKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'
$configFolder = Get-ItemPropertyValue -LiteralPath $configKey -Name VDDPATH -ErrorAction SilentlyContinue
$managedFolder = Join-Path $env:ProgramFiles 'DeskCast Virtual Display'
$existing = Get-CimInstance Win32_PnPEntity -Filter "PNPClass='Display'" |
    Where-Object { $_.HardwareID -contains $hardwareId } | Select-Object -First 1
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    $sender = Join-Path (Split-Path -Parent $PSCommandPath) 'engine\bin\open-airplay-sender.exe'
    $rule = & netsh advfirewall firewall show rule name='DeskCast mirror sender' verbose | Out-String
    $driverReady = $existing -and $configFolder -eq $managedFolder
    if ($driverReady -and $rule.IndexOf($sender, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
        Write-Output 'The virtual display driver is already installed.'
        exit 0
    }
    $powershell = Join-Path $env:WINDIR 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $arguments = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $PSCommandPath, '-PackageDirectory', $PackageDirectory)
    if ($SilentInstall) { $arguments += '-SilentInstall' }
    try {
        $elevated = Start-Process -FilePath $powershell -ArgumentList $arguments -Verb RunAs -Wait -PassThru
    } catch {
        throw 'Display Cast needs administrator approval once to install its virtual display driver.'
    }
    if (-not $elevated) { throw 'Display Cast needs administrator approval once to install its virtual display driver.' }
    exit $elevated.ExitCode
}
function Register-DisplayCastHelper {
    $helper = Join-Path (Split-Path -Parent $PSCommandPath) 'set-virtual-display-state.ps1'
    if (-not (Test-Path -LiteralPath $helper)) {
        throw "Display Cast could not find $helper."
    }
    $requestDir = Join-Path $env:ProgramData 'DeskCast'
    New-Item -ItemType Directory -Force -Path $requestDir | Out-Null
    $acl = Get-Acl -LiteralPath $requestDir
    $users = New-Object System.Security.Principal.SecurityIdentifier 'S-1-5-32-545'
    $rule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        $users, 'Modify', 'ContainerInherit, ObjectInherit', 'None', 'Allow')
    $acl.SetAccessRule($rule)
    Set-Acl -LiteralPath $requestDir -AclObject $acl

    $action = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -Argument "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File `"$helper`""
    $principal = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances Queue -ExecutionTimeLimit (New-TimeSpan -Minutes 2)
    Register-ScheduledTask -TaskName 'Display Cast Virtual Display' -Action $action -Principal $principal -Settings $settings -Force | Out-Null

    # schtasks /Run is limited to administrators. Authenticated users need read
    # and execute on the task so the tray app can start it through Task Scheduler.
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $task = $scheduler.GetFolder('\').GetTask('Display Cast Virtual Display')
    $descriptor = $task.GetSecurityDescriptor(0xF)
    if ($descriptor -notmatch 'A;;GRGX;;;AU' -and $descriptor -notmatch 'A;;0x1200a9;;;AU') {
        $task.SetSecurityDescriptor($descriptor + '(A;;GRGX;;;AU)', 0)
    }
    $sender = Join-Path (Split-Path -Parent $PSCommandPath) 'engine\bin\open-airplay-sender.exe'
    if (Test-Path -LiteralPath $sender) {
        & netsh advfirewall firewall delete rule name='DeskCast mirror sender' | Out-Null
        & netsh advfirewall firewall add rule name='DeskCast mirror sender' dir=in action=allow program="$sender" enable=yes profile=any | Out-Null
    }
    Write-Output 'Registered the Display Cast virtual display helper.'
}

# A disabled adapter is the idle state, so an upgrade must not treat it as a missing driver.
if ($existing -and ($existing.ConfigManagerErrorCode -eq 0 -or $configFolder -eq $managedFolder)) {
    if ($configFolder -eq $managedFolder) {
        Register-DisplayCastHelper
    } else {
        Write-Output 'Using the existing MttVDD device managed outside Display Cast.'
    }
    exit 0
}

if (-not $configFolder) {
    $configFolder = $managedFolder
    $configFile = Join-Path $configFolder 'vdd_settings.xml'
    [xml]$settings = Get-Content -LiteralPath (Join-Path $PackageDirectory 'vdd_settings.xml') -Raw
    $resolution = $settings.CreateElement('resolution')
    foreach ($entry in ([ordered]@{ width = '1280'; height = '720'; refresh_rate = '60' }).GetEnumerator()) {
        $element = $settings.CreateElement($entry.Key)
        $element.InnerText = $entry.Value
        [void]$resolution.AppendChild($element)
    }
    [void]$settings.vdd_settings.resolutions.AppendChild($resolution)
    New-Item -ItemType Directory -Path $configFolder -Force | Out-Null
    $settings.Save($configFile)
    New-Item -Path $configKey -Force | Out-Null
    New-ItemProperty -LiteralPath $configKey -Name VDDPATH -Value $configFolder -PropertyType String -Force | Out-Null
}

Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class DeskCastDriverSetup {
    [StructLayout(LayoutKind.Sequential)]
    private struct DeviceInfo {
        public UInt32 Size;
        public Guid ClassGuid;
        public UInt32 DevInst;
        public IntPtr Reserved;
    }

    [DllImport("setupapi.dll", SetLastError = true)]
    private static extern IntPtr SetupDiCreateDeviceInfoList(ref Guid classGuid, IntPtr parent);

    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetupDiCreateDeviceInfo(IntPtr set, string name, ref Guid classGuid,
        string description, IntPtr parent, UInt32 flags, ref DeviceInfo device);

    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetupDiSetDeviceRegistryProperty(IntPtr set, ref DeviceInfo device,
        UInt32 property, byte[] value, UInt32 bytes);

    [DllImport("setupapi.dll", SetLastError = true)]
    private static extern bool SetupDiCallClassInstaller(UInt32 function, IntPtr set, ref DeviceInfo device);

    [DllImport("setupapi.dll")]
    private static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);

    [DllImport("newdev.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool UpdateDriverForPlugAndPlayDevices(IntPtr parent, string hardwareId,
        string inf, UInt32 flags, out bool reboot);

    private static void Check(bool result) {
        if (!result) throw new Win32Exception(Marshal.GetLastWin32Error());
    }

    public static bool Install(string hardwareId, string inf, bool createDevice, bool silentInstall) {
        var classGuid = new Guid("4D36E968-E325-11CE-BFC1-08002BE10318");
        var set = SetupDiCreateDeviceInfoList(ref classGuid, IntPtr.Zero);
        if (set == new IntPtr(-1)) throw new Win32Exception(Marshal.GetLastWin32Error());
        var device = new DeviceInfo { Size = (UInt32)Marshal.SizeOf(typeof(DeviceInfo)) };
        var registered = false;
        try {
            if (createDevice) {
                const UInt32 GenerateId = 1;
                const UInt32 HardwareId = 1;
                const UInt32 RegisterDevice = 0x19;
                Check(SetupDiCreateDeviceInfo(set, "Display", ref classGuid, "Virtual Display Driver",
                    IntPtr.Zero, GenerateId, ref device));
                var ids = Encoding.Unicode.GetBytes(hardwareId + "\0\0");
                Check(SetupDiSetDeviceRegistryProperty(set, ref device, HardwareId, ids, (UInt32)ids.Length));
                Check(SetupDiCallClassInstaller(RegisterDevice, set, ref device));
                registered = true;
            }

            const UInt32 NonInteractive = 4;
            bool reboot;
            UInt32 flags = silentInstall ? NonInteractive : 0u;
            if (!UpdateDriverForPlugAndPlayDevices(IntPtr.Zero, hardwareId, inf, flags, out reboot)) {
                int error = Marshal.GetLastWin32Error();
                if (silentInstall && error == unchecked((int)0xE0000242)) {
                    throw new Win32Exception(error, "Silent driver installation needs SignPath Foundation in Windows Trusted Publishers (0xE0000242).");
                }
                throw new Win32Exception(error);
            }
            return reboot;
        } catch {
            const UInt32 RemoveDevice = 5;
            if (registered) SetupDiCallClassInstaller(RemoveDevice, set, ref device);
            throw;
        } finally {
            SetupDiDestroyDeviceInfoList(set);
        }
    }
}
'@

if ([DeskCastDriverSetup]::Install($hardwareId, $inf, -not $existing, $SilentInstall.IsPresent)) {
    Write-Output 'Restart Windows to finish installing the virtual display driver.'
    exit 3010
}
if ((Get-ItemPropertyValue -LiteralPath $configKey -Name VDDPATH -ErrorAction SilentlyContinue) -eq $managedFolder) {
    Register-DisplayCastHelper
}
Write-Output 'Installed the MttVDD virtual display driver.'
