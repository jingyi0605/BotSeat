$ErrorActionPreference = "Stop"

# Ensure TLS 1.2 on Windows PowerShell 5.1 (.NET Framework 4.x) before calling GitHub HTTPS endpoints.
if ($PSVersionTable.PSEdition -ne "Core") {
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
}

# Scratch directory for the download and the installer transcript; removed in the final block.
$temporaryDirectory = Join-Path ([System.IO.Path]::GetTempPath()) ("botseat-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $temporaryDirectory | Out-Null
$installerLog = Join-Path $temporaryDirectory "installer.log"

# Append a timestamped line to the installer transcript (handed to `botseat install`,
# which copies it into <install dir>\logs\install-*.log).
function TLog([string]$Line) {
  try {
    $ts = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
    Add-Content -LiteralPath $installerLog -Value "[$ts] $Line" -Encoding UTF8
  } catch { }
}

function Fail([string]$Message) {
  TLog "ERROR: $Message"
  Remove-Item -Recurse -Force $temporaryDirectory -ErrorAction SilentlyContinue
  Write-Error "BotSeat installer: $Message"
  exit 1
}

$installerColor = -not [Console]::IsOutputRedirected -and -not (Test-Path Env:NO_COLOR) -and $env:TERM -ne "dumb"
function Write-Step([string]$Mark, [string]$Message, [string]$Color = "Cyan") {
  if ($installerColor) { Write-Host "  $Mark $Message" -ForegroundColor $Color }
  else { Write-Host "  $Mark $Message" }
  TLog "$Mark $Message"
}

Write-Host ""
Write-Step "BOTSEAT" "/ install"
Write-Host "  Windows"
Write-Host ""

$hasLanguageArg = ($args | Where-Object { $_ -eq "--language" -or $_ -like "--language=*" }).Count -gt 0
if (-not $env:BOTSEAT_LANGUAGE -and -not $hasLanguageArg -and $env:BOTSEAT_SKIP_INSTALL -ne "1" -and -not [Console]::IsInputRedirected -and -not [Console]::IsOutputRedirected) {
  Write-Host "Select language / 选择语言:"
  Write-Host "  1) English (default)"
  Write-Host "  2) 简体中文"
  $langChoice = (Read-Host "Choice / 请选择 [1]").Trim().ToLowerInvariant()
  if ($langChoice -in @("2", "zh", "zh-cn", "zh_cn", "cn", "chinese")) {
    $env:BOTSEAT_LANGUAGE = "zh-CN"
  } else {
    $env:BOTSEAT_LANGUAGE = "en"
  }
  Write-Host ""
}

$isZh = $env:BOTSEAT_LANGUAGE -and ($env:BOTSEAT_LANGUAGE.ToLowerInvariant().StartsWith("zh"))
function Msg([string]$En, [string]$Zh) {
  if ($isZh) { return $Zh } else { return $En }
}

$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
switch ($architecture) {
  "x64" { $assetName = "botseat-windows-x86_64.exe" }
  "arm64" { $assetName = "botseat-windows-x86_64.exe" }
  default { Fail "unsupported Windows architecture: $architecture" }
}

$repository = if ($env:BOTSEAT_REPOSITORY) { $env:BOTSEAT_REPOSITORY } else { "jingyi0605/BotSeat" }
$requestedVersion = if ($env:BOTSEAT_VERSION) { $env:BOTSEAT_VERSION } else { "latest" }
$channelExplicit = [bool]$env:BOTSEAT_UPDATE_CHANNEL
$updateChannel = if ($env:BOTSEAT_UPDATE_CHANNEL) { $env:BOTSEAT_UPDATE_CHANNEL.ToLowerInvariant() } else { "stable" }
$releaseBaseOverride = $env:BOTSEAT_RELEASE_BASE_URL
# Stamped with the release tag (e.g. v1.2.3) by the release workflow. An unstamped copy
# (straight from the repository) keeps the placeholder and resolves the version online.
$bundledReleaseTag = "@BOTSEAT_RELEASE_TAG@"
if ($bundledReleaseTag -notmatch '^v[0-9]') { $bundledReleaseTag = $null }

TLog "installer: os=windows arch=$architecture repo=$repository requested_version=$requestedVersion channel=$updateChannel channel_explicit=$channelExplicit bundled_tag=$bundledReleaseTag custom_base=$releaseBaseOverride"

# Compare two vX.Y.Z[-pre][+build] tags by SemVer precedence; returns -1, 0 or 1.
function Compare-ReleaseTag([string]$Left, [string]$Right) {
  $pattern = '^v(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?'
  $a = [regex]::Match($Left, $pattern)
  $b = [regex]::Match($Right, $pattern)
  for ($i = 1; $i -le 3; $i++) {
    $x = [long]$a.Groups[$i].Value
    $y = [long]$b.Groups[$i].Value
    if ($x -ne $y) { if ($x -gt $y) { return 1 } else { return -1 } }
  }
  $preA = $a.Groups[4].Value
  $preB = $b.Groups[4].Value
  if ($preA -ceq $preB) { return 0 }
  if (-not $preA) { return 1 }
  if (-not $preB) { return -1 }
  $partsA = $preA.Split('.')
  $partsB = $preB.Split('.')
  for ($i = 0; $i -lt [Math]::Min($partsA.Length, $partsB.Length); $i++) {
    $x = $partsA[$i]
    $y = $partsB[$i]
    if ($x -ceq $y) { continue }
    $xNumeric = $x -match '^\d+$'
    $yNumeric = $y -match '^\d+$'
    if ($xNumeric -and $yNumeric) { if ([long]$x -gt [long]$y) { return 1 } else { return -1 } }
    if ($xNumeric) { return -1 }
    if ($yNumeric) { return 1 }
    if ([string]::CompareOrdinal($x, $y) -gt 0) { return 1 } else { return -1 }
  }
  if ($partsA.Length -gt $partsB.Length) { return 1 }
  if ($partsA.Length -lt $partsB.Length) { return -1 }
  return 0
}

# Highest vX.Y.Z* tag by SemVer precedence, or $null. GitHub listings are not SemVer-ordered
# (e.g. v0.1.0-beta.9 before v0.1.0-beta.10), so never trust the first entry.
function Select-NewestReleaseTag([string[]]$Tags) {
  $best = $null
  foreach ($tag in $Tags) {
    if ($tag -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+') { continue }
    if (-not $best -or (Compare-ReleaseTag $tag $best) -gt 0) { $best = $tag }
  }
  return $best
}

# Newest published vX.Y.Z* tag (including prereleases), or $null.
function Find-BetaTag {
  try {
    $atom = (Invoke-WebRequest "https://github.com/$repository/releases.atom" -UseBasicParsing).Content
    $atomTags = [regex]::Matches($atom, '/releases/tag/(v[0-9]+\.[0-9]+\.[0-9]+[^"<]*)') | ForEach-Object { $_.Groups[1].Value }
    $tag = Select-NewestReleaseTag @($atomTags)
    if ($tag) { TLog "beta lookup: releases.atom -> $tag"; return $tag }
  } catch { TLog "beta lookup: releases.atom failed: $($_.Exception.Message)" }
  try {
    $releases = Invoke-RestMethod "https://api.github.com/repos/$repository/releases?per_page=20"
    $apiTags = $releases | Where-Object { -not $_.draft -and $_.tag_name -match '^v[0-9]+\.[0-9]+\.[0-9]+' } | ForEach-Object { $_.tag_name }
    $tag = Select-NewestReleaseTag @($apiTags)
    TLog "beta lookup: api.github.com -> $tag"
    if ($tag) { return $tag }
  } catch { TLog "beta lookup: api.github.com failed: $($_.Exception.Message)" }
  return $null
}

# Latest stable tag, or $null when there is no stable release or the lookup fails.
function Find-StableTag {
  try {
    $resp = Invoke-WebRequest "https://github.com/$repository/releases/latest" -UseBasicParsing -MaximumRedirection 0 -ErrorAction SilentlyContinue
    $loc = $resp.Headers["Location"]
    TLog "stable lookup: releases/latest -> $loc"
    if ($loc -match '/releases/tag/(v[0-9]+\.[0-9]+\.[0-9]+[^/?#]*)') { return $Matches[1] }
    if ($loc -match '/releases/?$') { return $null }
  } catch { TLog "stable lookup: releases/latest failed: $($_.Exception.Message)" }
  try {
    $latestTag = (Invoke-RestMethod "https://api.github.com/repos/$repository/releases/latest").tag_name
    TLog "stable lookup: api.github.com -> $latestTag"
    if ($latestTag -match '^v[0-9]+\.[0-9]+\.[0-9]+') { return $latestTag }
  } catch { TLog "stable lookup: api.github.com failed: $($_.Exception.Message)" }
  return $null
}

$noReleaseMessage = Msg "could not find a published BotSeat release on GitHub. Check connectivity to github.com or set BOTSEAT_VERSION=vX.Y.Z." "未能在 GitHub 上找到已发布的 BotSeat 版本，请检查与 github.com 的网络连接，或显式设置 BOTSEAT_VERSION=vX.Y.Z。"
if ($requestedVersion -ne "latest") {
  $releaseTag = if ($requestedVersion.StartsWith("v")) { $requestedVersion } else { "v$requestedVersion" }
  $versionSource = Msg "set by BOTSEAT_VERSION" "由 BOTSEAT_VERSION 指定"
} elseif ($bundledReleaseTag -and -not $channelExplicit -and -not $releaseBaseOverride) {
  $releaseTag = $bundledReleaseTag
  $versionSource = Msg "the release this installer was downloaded from" "与本安装脚本所属发布一致"
} elseif ($releaseBaseOverride) {
  $releaseTag = "custom"
  $versionSource = Msg "custom release URL" "自定义发布地址"
} elseif ($updateChannel -eq "beta") {
  $releaseTag = Find-BetaTag
  if (-not $releaseTag) { Fail $noReleaseMessage }
  $versionSource = Msg "latest beta" "最新 beta 版"
} else {
  $releaseTag = Find-StableTag
  if ($releaseTag) {
    $versionSource = Msg "latest stable" "最新正式版"
  } else {
    Write-Step "!" (Msg "No stable release found; falling back to the latest beta." "未找到正式版（stable），自动改用最新 beta 版。") "Yellow"
    $releaseTag = Find-BetaTag
    if (-not $releaseTag) { Fail $noReleaseMessage }
    $versionSource = Msg "latest beta (no stable release yet)" "最新 beta 版（暂无正式版）"
  }
}

$releaseBase = if ($releaseBaseOverride) { $releaseBaseOverride.TrimEnd("/") } else { "https://github.com/$repository/releases/download/$releaseTag" }
Write-Step ([char]0x2713) (Msg "Version $releaseTag ($versionSource)" "安装版本 $releaseTag（$versionSource）") "Green"
TLog "download root: $releaseBase"

$binaryPath = Join-Path $temporaryDirectory $assetName
$checksumsPath = Join-Path $temporaryDirectory "SHA256SUMS"
$binDirectory = if ($env:BOTSEAT_BIN_DIR) { $env:BOTSEAT_BIN_DIR } else { Join-Path $env:LOCALAPPDATA "BotSeat\bin" }
$installedBinary = Join-Path $binDirectory "botseat.exe"

$installerProgressPreference = $ProgressPreference
$ProgressPreference = "SilentlyContinue"
try {
  Write-Step ([char]0x25C7) (Msg "Downloading CLI $releaseTag$([char]0x2026)" "正在下载 CLI $releaseTag$([char]0x2026)")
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
  Write-Step ([char]0x2713) (Msg "Download verified" "下载校验通过") "Green"

  New-Item -ItemType Directory -Force -Path $binDirectory | Out-Null
  Copy-Item -Force $binaryPath $installedBinary
  Write-Step ([char]0x2713) (Msg "CLI installed" "CLI 已安装") "Green"
  Write-Host "    $installedBinary"

  if ($env:BOTSEAT_NO_MODIFY_PATH -ne "1") {
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $userPath) { $userPath = "" }
    if (-not (($userPath -split ";") -contains $binDirectory)) {
      $newPath = if ($userPath) { "$($userPath.TrimEnd(";"));$binDirectory" } else { $binDirectory }
      [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
      Write-Host "  $(Msg "Added $binDirectory to your PATH." "已将 $binDirectory 添加到用户 PATH。")"
    }
    if (-not (($env:Path -split ";") -contains $binDirectory)) {
      $env:Path = if ($env:Path) { "$($env:Path.TrimEnd(";"));$binDirectory" } else { $binDirectory }
    }
  }

  if ($env:BOTSEAT_SKIP_INSTALL -eq "1") {
    TLog "BOTSEAT_SKIP_INSTALL=1: CLI installed, server setup skipped"
    return
  }

  Write-Host ""
  Write-Step (Msg "SERVER" "服务") (Msg "SETUP" "配置")
  Write-Host ""
  TLog "handing off to: $installedBinary install $args"
  $env:BOTSEAT_INSTALLER_LOG = $installerLog
  & $installedBinary install @args
  $cliStatus = $LASTEXITCODE
  if ($cliStatus -ne 0) {
    Write-Host ""
    Write-Host "  $(Msg "Server setup did not finish (exit code $cliStatus). The CLI is installed; after fixing the issue above, rerun this installer or run: botseat install" "服务配置未完成（退出码 $cliStatus）。CLI 已安装，处理上述问题后可重新运行本安装脚本，或执行：botseat install")"
    exit $cliStatus
  }
} finally {
  $ProgressPreference = $installerProgressPreference
  Remove-Item -Recurse -Force $temporaryDirectory -ErrorAction SilentlyContinue
}
