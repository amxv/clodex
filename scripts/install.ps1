# Install clodex from GitHub Releases on Windows (x86_64).
#   irm https://clodex.ashray.xyz/install.ps1 | iex
# Environment:
#   CLODEX_VERSION   release tag to install (default: latest), e.g. v0.1.0
#   CLODEX_BIN_DIR   install directory (default: %LOCALAPPDATA%\Programs\clodex)
#   CLODEX_NO_SETUP  set to skip the offer to run `clodex setup` at the end
$ErrorActionPreference = 'Stop'

$repo = 'amxv/clodex'
$version = if ($env:CLODEX_VERSION) { $env:CLODEX_VERSION } else { 'latest' }
$target = 'x86_64-pc-windows-gnu'
$asset = "clodex-$target.zip"
$base = if ($version -eq 'latest') {
  "https://github.com/$repo/releases/latest/download"
} else {
  "https://github.com/$repo/releases/download/$version"
}
$binDir = if ($env:CLODEX_BIN_DIR) { $env:CLODEX_BIN_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\clodex' }

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("clodex-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
  Write-Host "clodex: downloading $asset ($version)"
  Invoke-WebRequest -UseBasicParsing "$base/$asset" -OutFile (Join-Path $tmp $asset)
  Invoke-WebRequest -UseBasicParsing "$base/SHA256SUMS" -OutFile (Join-Path $tmp 'SHA256SUMS')
  $line = Get-Content (Join-Path $tmp 'SHA256SUMS') | Where-Object { $_ -match " $([regex]::Escape($asset))$" }
  if (-not $line) { throw "clodex: $asset is not listed in SHA256SUMS" }
  $expected = ($line -split '\s+')[0].ToLower()
  $actual = (Get-FileHash -Algorithm SHA256 (Join-Path $tmp $asset)).Hash.ToLower()
  if ($expected -ne $actual) { throw "clodex: checksum mismatch for $asset" }
  Expand-Archive -Path (Join-Path $tmp $asset) -DestinationPath $tmp -Force
  New-Item -ItemType Directory -Force -Path $binDir | Out-Null
  Copy-Item -Force (Join-Path $tmp "clodex-$target\clodex.exe") (Join-Path $binDir 'clodex.exe')
  Write-Host "clodex: installed $binDir\clodex.exe"
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  if (-not ($userPath -split ';' | Where-Object { $_ -eq $binDir })) {
    [Environment]::SetEnvironmentVariable('Path', "$userPath;$binDir", 'User')
    Write-Host "clodex: added $binDir to your user PATH (open a new terminal)"
  }
  if (-not (Get-Command bash.exe -ErrorAction SilentlyContinue) -and -not (Test-Path "$env:ProgramFiles\Git\bin\bash.exe")) {
    Write-Host "clodex: install Git for Windows for the Bash tool: https://git-scm.com/downloads/win"
  }
} finally {
  Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
# Hand off to setup.
if (-not $env:CLODEX_NO_SETUP -and [Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {
  $answer = Read-Host "clodex: run 'clodex setup' now to connect claude.ai? [Y/n]"
  if ($answer -eq '' -or $answer -match '^(y|yes)$') {
    & (Join-Path $binDir 'clodex.exe') setup
    return
  }
}
Write-Host "clodex: next, run: clodex setup"
