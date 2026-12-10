param([Parameter(Mandatory)][string]$TargetDirectory)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDirectory)
$flags = @(
    "--remap-path-prefix=$repo=/nightdrive/source"
    "--remap-path-prefix=$cargoHome=/nightdrive/cargo"
    "--remap-path-prefix=$target=/nightdrive/build"
)
$previous = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location $repo
try {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    # Explicit target: the release flags must not replace paths used by host build scripts.
    cargo build --release --locked -p victory --target x86_64-pc-windows-msvc --target-dir $target
    if ($LASTEXITCODE) { throw "Victory release build failed (exit $LASTEXITCODE)" }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previous
    Pop-Location
}