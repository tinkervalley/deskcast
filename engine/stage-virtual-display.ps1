# Stages the signed x64 and ARM64 MttVDD packages and their license for the DeskCast installer.
$ErrorActionPreference = 'Stop'
$version = '25.7.23'
$packages = @(
    @{
        Name = 'x64'
        File = 'VirtualDisplayDriver-x86.Driver.Only.zip'
        Hash = 'e24210692b442b39af763536330ce78b423f19342b7a7792c26de3944e418b3a'
    }
    @{
        Name = 'arm64'
        File = 'VirtualDisplayDriver-ARM64.Driver.Only.zip'
        Hash = 'dcd487161469c726bab60f174a7e7f70ee02afd437cad0d5c0e6755953de5a25'
    }
)
$tempDir = Join-Path ([IO.Path]::GetTempPath()) ('deskcast-vdd-' + [guid]::NewGuid().ToString('N'))
$destination = Join-Path $PSScriptRoot 'runtime/virtual-display'
try {
    New-Item -ItemType Directory -Path $tempDir | Out-Null
    New-Item -ItemType Directory -Force -Path $destination | Out-Null
    foreach ($driver in $packages) {
        $archive = Join-Path $tempDir "$($driver.Name).zip"
        Invoke-WebRequest -Uri "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/$version/$($driver.File)" -OutFile $archive
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $driver.Hash) {
            throw "The $($driver.Name) virtual display driver archive did not match its pinned SHA-256."
        }
        $extract = Join-Path $tempDir $driver.Name
        Expand-Archive -LiteralPath $archive -DestinationPath $extract
        $package = Join-Path $extract 'VirtualDisplayDriver'
        $catalog = Get-AuthenticodeSignature -FilePath (Join-Path $package 'mttvdd.cat')
        if ($catalog.Status -ne 'Valid' -or $catalog.SignerCertificate.Subject -notmatch 'CN=SignPath Foundation(?:,|$)') {
            throw "Unexpected $($driver.Name) virtual display catalog signature: $($catalog.Status)."
        }
        $driverDestination = Join-Path $destination $driver.Name
        New-Item -ItemType Directory -Force -Path $driverDestination | Out-Null
        foreach ($name in 'mttvdd.cat', 'MttVDD.inf', 'MttVDD.dll', 'vdd_settings.xml') {
            Copy-Item -LiteralPath (Join-Path $package $name) -Destination $driverDestination -Force
        }
    }
    Invoke-WebRequest -Uri 'https://raw.githubusercontent.com/VirtualDrivers/Virtual-Display-Driver/d437ebc9b44a14ce6e5cc9c8b7f6beb08d6faf77/LICENSE' -OutFile (Join-Path $destination 'LICENSE-MttVDD.txt')
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force
    }
}
