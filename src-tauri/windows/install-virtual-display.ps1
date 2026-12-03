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
if ($existing -and $existing.ConfigManagerErrorCode -eq 0) {
    if ($configFolder -eq $managedFolder) {
        # An older build may have left the device started with no usable monitor path.
        # Restart our adapter so it announces the monitor again before setup disconnects it.
        & "$env:WINDIR\System32\pnputil.exe" /restart-device $existing.PNPDeviceID
        $restartCode = $LASTEXITCODE
        if ($restartCode -eq 3010) { exit 3010 }
        if ($restartCode -eq 0) {
            Write-Output 'Restarted the Display Cast virtual display adapter.'
        } else {
            Write-Output "Could not restart the Display Cast virtual display adapter (code $restartCode). Continuing with idle cleanup."
        }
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
Write-Output 'Installed the MttVDD virtual display driver.'
