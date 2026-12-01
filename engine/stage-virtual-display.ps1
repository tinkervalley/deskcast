# Stages the signed x64 MttVDD package and its license for the DeskCast installer.
$ErrorActionPreference = 'Stop'
$version = '25.7.23'
$expectedHash = 'e24210692b442b39af763536330ce78b423f19342b7a7792c26de3944e418b3a'
$tempDir = Join-Path ([IO.Path]::GetTempPath()) ('deskcast-vdd-' + [guid]::NewGuid().ToString('N'))
$destination = Join-Path $PSScriptRoot 'runtime/virtual-display'
try {
    New-Item -ItemType Directory -Path $tempDir | Out-Null
    $archive = Join-Path $tempDir 'driver.zip'
    Invoke-WebRequest -Uri "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/$version/VirtualDisplayDriver-x86.Driver.Only.zip" -OutFile $archive
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expectedHash) {
        throw 'The virtual display driver archive did not match its pinned SHA-256.'
    }
    Expand-Archive -LiteralPath $archive -DestinationPath $tempDir
    $package = Join-Path $tempDir 'VirtualDisplayDriver'
    $catalog = Get-AuthenticodeSignature -FilePath (Join-Path $package 'mttvdd.cat')
    if ($catalog.Status -ne 'Valid' -or $catalog.SignerCertificate.Subject -notmatch 'CN=SignPath Foundation(?:,|$)') {
        throw "Unexpected virtual display catalog signature: $($catalog.Status)."
    }

    New-Item -ItemType Directory -Force -Path $destination | Out-Null
    foreach ($name in 'mttvdd.cat', 'MttVDD.inf', 'MttVDD.dll', 'vdd_settings.xml') {
        Copy-Item -LiteralPath (Join-Path $package $name) -Destination $destination -Force
    }
    Invoke-WebRequest -Uri 'https://raw.githubusercontent.com/VirtualDrivers/Virtual-Display-Driver/d437ebc9b44a14ce6e5cc9c8b7f6beb08d6faf77/LICENSE' -OutFile (Join-Path $destination 'LICENSE-MttVDD.txt')
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force
    }
}
