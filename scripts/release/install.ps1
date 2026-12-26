$ErrorActionPreference = "Stop"

# Ensure TLS 1.2 on Windows PowerShell 5.1 (.NET Framework 4.x) before calling GitHub HTTPS endpoints.
if ($PSVersionTable.PSEdition -ne "Core") {
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
}

function Fail([string]$Message) {
  Write-Error "BotSeat installer: $Message"
  exit 1
}

$installerColor = -not [Console]::IsOutputRedirected -and -not (Test-Path Env:NO_COLOR) -and $env:TERM -ne "dumb"
function Write-Step([string]$Mark, [string]$Message, [string]$Color = "Cyan") {
  if ($installerColor) { Write-Host "  $Mark $Message" -ForegroundColor $Color }
  else { Write-Host "  $Mark $Message" }
}

Write-Host ""
Write-Step "BOTSEAT" "/ install"
Write-Host "  Windows"
Write-Host ""

$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
switch ($architecture) {
  "x64" { $assetName = "botseat-windows-x86_64.exe" }
  "arm64" { $assetName = "botseat-windows-x86_64.exe" }
  default { Fail "unsupported Windows architecture: $architecture" }
}

$repository = if ($env:BOTSEAT_REPOSITORY) { $env:BOTSEAT_REPOSITORY } else { "jingyi0605/BotSeat" }
$requestedVersion = if ($env:BOTSEAT_VERSION) { $env:BOTSEAT_VERSION } else { "latest" }
$updateChannel = if ($env:BOTSEAT_UPDATE_CHANNEL) { $env:BOTSEAT_UPDATE_CHANNEL.ToLowerInvariant() } else { "stable" }
$releaseBaseOverride = $env:BOTSEAT_RELEASE_BASE_URL

if ($releaseBaseOverride) {
  $releaseBase = $releaseBaseOverride.TrimEnd("/")
  $releaseTag = if ($requestedVersion -eq "latest") { "custom" } elseif ($requestedVersion.StartsWith("v")) { $requestedVersion } else { "v$requestedVersion" }
} else {
  if ($requestedVersion -eq "latest") {
    if ($updateChannel -eq "beta") {
      try {
        $releases = Invoke-RestMethod "https://api.github.com/repos/$repository/releases?per_page=20"
        $candidate = $releases | Where-Object { -not $_.draft -and $_.tag_name -match '^v[0-9]+\.[0-9]+\.[0-9]+' } | Select-Object -First 1
        if (-not $candidate -or -not $candidate.tag_name) { Fail "no beta BotSeat release (vX.Y.Z*) was found on GitHub." }
        $releaseTag = $candidate.tag_name
      } catch {
        Fail "could not look up beta BotSeat releases on GitHub. Check your connection or set BOTSEAT_VERSION."
      }
    } else {
      try {
        $latestTag = (Invoke-RestMethod "https://api.github.com/repos/$repository/releases/latest").tag_name
        if (-not $latestTag -or $latestTag -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+') {
          Fail "latest GitHub release tag '$latestTag' is not a vX.Y.Z server release."
        }
        $releaseTag = $latestTag
      } catch {
        Fail "no public stable BotSeat release is available yet. Set BOTSEAT_UPDATE_CHANNEL=beta or BOTSEAT_VERSION=v0.1.0-beta.2 to install a beta release."
      }
    }
  } else {
    $releaseTag = if ($requestedVersion.StartsWith("v")) { $requestedVersion } else { "v$requestedVersion" }
  }
  $releaseBase = "https://github.com/$repository/releases/download/$releaseTag"
}

$temporaryDirectory = Join-Path ([System.IO.Path]::GetTempPath()) ("botseat-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $temporaryDirectory | Out-Null
$binaryPath = Join-Path $temporaryDirectory $assetName
$checksumsPath = Join-Path $temporaryDirectory "SHA256SUMS"
$binDirectory = if ($env:BOTSEAT_BIN_DIR) { $env:BOTSEAT_BIN_DIR } else { Join-Path $env:LOCALAPPDATA "BotSeat\bin" }
$installedBinary = Join-Path $binDirectory "botseat.exe"

$installerProgressPreference = $ProgressPreference
$ProgressPreference = "SilentlyContinue"
try {
  Write-Step ([char]0x25C7) "Downloading CLI $releaseTag$([char]0x2026)"
  Invoke-WebRequest "$releaseBase/$assetName" -UseBasicParsing -OutFile $binaryPath
  Invoke-WebRequest "$releaseBase/SHA256SUMS" -UseBasicParsing -OutFile $checksumsPath
  $checksumLine = Get-Content $checksumsPath | Where-Object {
    $fields = $_.Trim() -split "\s+", 2
    $fields.Count -eq 2 -and ((($fields[1].Trim() -replace "^\*", "") -replace "^\./", "") -replace "^.*/", "") -ceq $assetName
  } | Select-Object -First 1
  if (-not $checksumLine) { Fail "SHA256SUMS does not contain $assetName." }
  $expectedChecksum = ($checksumLine.Trim() -split "\s+")[0].ToLowerInvariant()
  $actualChecksum = (Get-FileHash -Algorithm SHA256 $binaryPath).Hash.ToLowerInvariant()
  if ($actualChecksum -ne $expectedChecksum) { Fail "the BotSeat CLI checksum did not match." }
  Write-Step ([char]0x2713) "Download verified" "Green"

  New-Item -ItemType Directory -Force -Path $binDirectory | Out-Null
  Copy-Item -Force $binaryPath $installedBinary
  Write-Step ([char]0x2713) "CLI installed" "Green"
  Write-Host "    $installedBinary"

  if ($env:BOTSEAT_NO_MODIFY_PATH -ne "1") {
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $userPath) { $userPath = "" }
    if (-not (($userPath -split ";") -contains $binDirectory)) {
      $newPath = if ($userPath) { "$($userPath.TrimEnd(";"));$binDirectory" } else { $binDirectory }
      [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
      Write-Host "  Added $binDirectory to your PATH."
    }
    if (-not (($env:Path -split ";") -contains $binDirectory)) {
      $env:Path = if ($env:Path) { "$($env:Path.TrimEnd(";"));$binDirectory" } else { $binDirectory }
    }
  }

  if ($env:BOTSEAT_SKIP_INSTALL -eq "1") {
    return
  }

  Write-Host ""
  Write-Step "SERVER" "SETUP"
  Write-Host ""
  & $installedBinary install @args
  if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
  }
} finally {
  $ProgressPreference = $installerProgressPreference
  Remove-Item -Recurse -Force $temporaryDirectory -ErrorAction SilentlyContinue
}
