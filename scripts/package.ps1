$ErrorActionPreference = 'Stop'
$prismarineRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $prismarineRoot
try {
    cargo build --locked --release --target x86_64-pc-windows-msvc --bin prismarine-netplay --bin prismarine-check --bin prismarine-room-server
    if ($LASTEXITCODE -ne 0) { throw 'The launcher and server build failed.' }
    cargo build --locked --release -p prismarine-th19 --target i686-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw 'The 32-bit Touhou 19 probe build failed.' }

    $prismarineDist = New-Item -ItemType Directory -Path 'dist' -Force
    $prismarinePackage = Join-Path $prismarineDist.FullName 'Prismarine-preview-win64.zip'
    Compress-Archive -LiteralPath @(
        'target/x86_64-pc-windows-msvc/release/prismarine-netplay.exe',
        'target/x86_64-pc-windows-msvc/release/prismarine-check.exe',
        'target/x86_64-pc-windows-msvc/release/prismarine-room-server.exe',
        'target/i686-pc-windows-msvc/release/prismarine_th19.dll',
        'deploy/turnserver.conf.example',
        'README.md',
        'docs',
        'LICENSE'
    ) -DestinationPath $prismarinePackage -Force
    Write-Output $prismarinePackage
} finally {
    Pop-Location
}
