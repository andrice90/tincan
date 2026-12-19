# Builds the Windows installer for testing, much faster than a release build.
# The release profile (Cargo.toml) uses fat LTO and one codegen unit for the smallest,
# fastest exe, so every build re-optimises the whole program. This turns those off and
# turns on incremental compilation through Cargo's environment overrides, so a change
# to the UI or one crate rebuilds in about a minute. The installer lands in the same
# place: target\release\bundle\nsis. Use `pnpm tauri build` (in ui) for a release.
# Switching between the two rebuilds everything once, because the settings differ.
$ErrorActionPreference = 'Stop'
$env:CARGO_PROFILE_RELEASE_LTO = 'false'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
$env:CARGO_PROFILE_RELEASE_INCREMENTAL = 'true'
$env:CARGO_PROFILE_RELEASE_OPT_LEVEL = '2'
Push-Location (Join-Path $PSScriptRoot '..\ui')
try {
    pnpm tauri build
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}
