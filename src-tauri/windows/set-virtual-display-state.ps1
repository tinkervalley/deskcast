# Enables, disables, or restarts the Display Cast virtual display adapter.
# The tray app writes one word to the request file and starts the scheduled task
# that runs this script as SYSTEM. The only accepted words are enable, disable,
# and restart. The script does nothing when another application owns the driver.
$ErrorActionPreference = 'Stop'

$managedFolder = Join-Path $env:ProgramFiles 'DeskCast Virtual Display'
$configKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'
$configFolder = Get-ItemPropertyValue -LiteralPath $configKey -Name VDDPATH -ErrorAction SilentlyContinue
if ($configFolder -ne $managedFolder) { exit 0 }

$requestPath = Join-Path $env:ProgramData 'DeskCast\virtual-display-request.txt'
if (-not (Test-Path -LiteralPath $requestPath)) { exit 1 }
$request = (Get-Content -LiteralPath $requestPath -Raw).Trim().ToLowerInvariant()
if ($request -notin @('enable', 'disable', 'restart')) { exit 1 }

$hardwareId = 'Root\MttVDD'
$devices = @(Get-CimInstance Win32_PnPEntity -Filter "PNPClass='Display'" | Where-Object {
    @($_.HardwareID) -contains $hardwareId
})
if ($devices.Count -eq 0) { exit 1 }

$pnputil = Join-Path $env:WINDIR 'System32\pnputil.exe'
foreach ($device in $devices) {
    $disabled = $device.ConfigManagerErrorCode -eq 22
    $started = $device.ConfigManagerErrorCode -eq 0
    switch ($request) {
        'disable' {
            if ($disabled) { continue }
            & $pnputil /disable-device $device.PNPDeviceID
        }
        'enable' {
            if ($started) { continue }
            & $pnputil /enable-device $device.PNPDeviceID
        }
        'restart' {
            & $pnputil /restart-device $device.PNPDeviceID
        }
    }
    if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) { exit $LASTEXITCODE }
}
exit 0
