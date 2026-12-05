param([switch]$Launch)

$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
$root = Split-Path -Parent $PSScriptRoot
$previousFxc = $env:GPUI_FXC_PATH

Push-Location $root
try {
    if ((rustc -vV) -notcontains "host: $target") {
        throw "Use a native Rust $target toolchain."
    }
    Get-Command perl.exe -ErrorAction Stop | Out-Null
    if (-not $env:GPUI_FXC_PATH) {
        $fxc = Get-Command fxc.exe -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($fxc) {
            $env:GPUI_FXC_PATH = $fxc.Source
        } else {
            $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
            $fxc = Get-ChildItem -Path (Join-Path $sdk '*\x64\fxc.exe') -File |
                Sort-Object { [Version]$_.Directory.Parent.Name } -Descending |
                Select-Object -First 1
            if (-not $fxc) {
                throw 'Install the Windows SDK with fxc.exe or set GPUI_FXC_PATH.'
            }
            $env:GPUI_FXC_PATH = $fxc.FullName
        }
    }

    cargo test --locked --workspace --features desktop --target $target
    if ($LASTEXITCODE -ne 0) { throw 'Windows workspace tests failed.' }
    cargo build --locked --release --features desktop --bin wavebox --target $target
    if ($LASTEXITCODE -ne 0) { throw 'Windows release build failed.' }

    if ($Launch) {
        $testCatalog = Join-Path ([System.IO.Path]::GetTempPath()) "Wavebox-Smoke-$([Guid]::NewGuid()).sqlite"
        cargo run --locked --release --features desktop --bin wavebox --target $target -- --catalog $testCatalog
        if ($LASTEXITCODE -ne 0) { throw 'Wavebox exited with an error.' }
    }
} finally {
    $env:GPUI_FXC_PATH = $previousFxc
    Pop-Location
}
