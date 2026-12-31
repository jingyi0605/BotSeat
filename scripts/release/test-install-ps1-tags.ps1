# Loads the tag selection functions from install.ps1 (without running the installer) and checks
# that the newest release tag is chosen by SemVer precedence rather than listing order.
# Usage: pwsh -NoProfile -File scripts/release/test-install-ps1-tags.ps1   (also runs on Windows PowerShell 5.1)
$ErrorActionPreference = "Stop"

$installer = Join-Path $PSScriptRoot "install.ps1"
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($installer, [ref]$tokens, [ref]$errors)
if ($errors.Count -gt 0) { throw "install.ps1 failed to parse: $($errors[0].Message)" }

foreach ($name in @("Compare-ReleaseTag", "Select-NewestReleaseTag")) {
  $fn = $ast.Find({
      param($node)
      $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }, $true)
  if (-not $fn) { throw "install.ps1 is missing function $name" }
  . ([scriptblock]::Create($fn.Extent.Text))
}

$cases = @(
  @{ Expected = "v0.1.0-beta.10"; Tags = @("v0.1.0-beta.9", "v0.1.0-beta.10", "v0.1.0-beta.8") },
  @{ Expected = "v0.1.0"; Tags = @("v0.1.0-beta.10", "v0.1.0", "v0.1.0-rc.1") },
  @{ Expected = "v0.1.0-rc.1"; Tags = @("v0.1.0-beta.10", "v0.1.0-rc.1", "v0.1.0-alpha.99") },
  @{ Expected = "v0.10.0"; Tags = @("v0.9.9", "v0.10.0", "v0.2.0") },
  @{ Expected = "v2.0.0-beta.2"; Tags = @("v1.9.9", "v2.0.0-beta.2", "v2.0.0-beta.1") },
  @{ Expected = "v0.1.0-beta.10"; Tags = @("v0.1.0-beta", "v0.1.0-beta.10", "v0.1.0-beta.2") },
  @{ Expected = "v0.1.0-beta.1"; Tags = @("v0.1.0-1", "v0.1.0-beta.1") },
  @{ Expected = "v1.0.0+build.5"; Tags = @("v0.9.0", "v1.0.0+build.5") },
  @{ Expected = "v0.2.0-beta.3"; Tags = @("v0.2.0-beta.3", "v0.2.0-beta.2") },
  @{ Expected = $null; Tags = @("not-a-tag", "desktop-v9.9.9") }
)

$failed = 0
foreach ($case in $cases) {
  $actual = Select-NewestReleaseTag $case.Tags
  if ($actual -ne $case.Expected) {
    $failed++
    Write-Host "FAIL: [$($case.Tags -join ', ')] -> '$actual' (expected '$($case.Expected)')"
  }
}
if ($failed -gt 0) { throw "$failed of $($cases.Count) install.ps1 tag selection cases failed" }
Write-Host "install.ps1 tag selection: $($cases.Count)/$($cases.Count) cases passed ($($PSVersionTable.PSEdition) $($PSVersionTable.PSVersion))."
