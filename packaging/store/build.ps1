<#
  Builds the Microsoft Store package of LS Code (an .msix file) from a finished lscode.exe.

    powershell -File packaging\store\build.ps1                 # x64, from target\release\lscode.exe
    powershell -File packaging\store\build.ps1 -Arch arm64 -Exe path\to\lscode-windows-arm64.exe
    powershell -File packaging\store\build.ps1 -Test           # a copy signed for trying out on this PC

  The three names that tie the package to the Store entry are read from identity.json next to this
  script (see identity.example.json). They come from Partner Center:
  Product management > Product identity. Until that file exists, stand-in names are used, which
  is fine for trying the package locally but will be refused by the Store.

  The package is not signed here: the Store signs it after it passes certification.
  Needs the Windows SDK (makeappx.exe and makepri.exe), which comes with Visual Studio's C++ tools.
#>
param(
  [ValidateSet("x64", "arm64")] [string]$Arch = "x64",
  [string]$Exe = "",
  [string]$Out = "",
  # Signs the package with a throwaway certificate so it can be installed on this PC before the Store has it.
  [switch]$Test
)

$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
$repo = Resolve-Path (Join-Path $here "..\..")
if (-not $Exe) { $Exe = Join-Path $repo "target\release\lscode.exe" }
if (-not $Out) { $Out = Join-Path $repo "target\store" }
if (-not (Test-Path $Exe)) { throw "There is no program at $Exe. Build it first: cargo build --release --locked" }

# The newest Windows SDK that has the packaging tools.
$kits = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
$sdk = Get-ChildItem $kits -Directory -ErrorAction SilentlyContinue |
  Where-Object { Test-Path (Join-Path $_.FullName "x64\makeappx.exe") } |
  Sort-Object { [version]$_.Name } | Select-Object -Last 1
if (-not $sdk) { throw "The Windows SDK was not found under $kits. Install it with the Visual Studio installer (Windows 11 SDK)." }
$tools = Join-Path $sdk.FullName "x64"

# The Store wants four numbers, keeps the last one for itself, and refuses a first number of 0.
# So the first number is always one higher than LS Code's own: 0.31.0 is 1.31.0.0 in the Store,
# and 1.0.0 will be 2.0.0.0, which keeps every release higher than the one before.
$cargo = Get-Content (Join-Path $repo "Cargo.toml") -Raw
if ($cargo -notmatch '(?m)^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"') { throw "Could not read the version from Cargo.toml." }
$version = "$([int]$Matches[1] + 1).$($Matches[2]).$($Matches[3]).0"

$identity = [pscustomobject]@{ name = "LessStrict.LSCode"; publisher = "CN=LS Code local test"; publisherDisplayName = "LessStrict" }
$identityFile = Join-Path $here "identity.json"
$real = Test-Path $identityFile
if ($real) {
  $identity = Get-Content $identityFile -Raw | ConvertFrom-Json
  foreach ($key in "name", "publisher", "publisherDisplayName") {
    if (-not $identity.$key) { throw "identity.json has no `"$key`"." }
  }
  if ($identity.publisher -notmatch '^CN=') { throw "The publisher in identity.json must start with CN= (copy it exactly from Partner Center)." }
}
$displayName = "LSCode"
$appDisplayName = "LS Code"
$alias = "lscode.exe"
if ($Test) {
  # A test copy gets its own identity, Start menu title, and terminal alias (lscode-test.exe) so it
  # sits cleanly beside the real Microsoft Store app without stealing Start search or `lscode`.
  # It keeps the local test publisher, because only a certificate this PC trusts can sign a package
  # it will install.
  $identity = [pscustomobject]@{ name = "$($identity.name).Test"; publisher = "CN=LS Code local test"; publisherDisplayName = $identity.publisherDisplayName }
  $displayName = "LSCode Test"
  $appDisplayName = "LS Code (Test)"
  $alias = "lscode-test.exe"
}

$stage = Join-Path $Out "stage-$Arch"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force (Join-Path $stage "Assets") | Out-Null
Copy-Item $Exe (Join-Path $stage "lscode.exe")
# The small program behind the Start menu entry: it opens LS Code's window without a console.
$window = Join-Path (Split-Path $Exe) "lscode-app.exe"
if (-not (Test-Path $window)) { throw "There is no lscode-app.exe next to $Exe. Build both: cargo build --release --locked" }
Copy-Item $window (Join-Path $stage "lscode-app.exe")
Copy-Item (Join-Path $here "assets\*.png") (Join-Path $stage "Assets")

function Protect-Xml([string]$text) { [System.Security.SecurityElement]::Escape($text) }
$manifest = (Get-Content (Join-Path $here "AppxManifest.xml") -Raw).
  Replace("{{IDENTITY_NAME}}", (Protect-Xml $identity.name)).
  Replace("{{PUBLISHER}}", (Protect-Xml $identity.publisher)).
  Replace("{{PUBLISHER_DISPLAY_NAME}}", (Protect-Xml $identity.publisherDisplayName)).
  Replace("{{DISPLAY_NAME}}", (Protect-Xml $displayName)).
  Replace("{{APP_DISPLAY_NAME}}", (Protect-Xml $appDisplayName)).
  Replace("{{ALIAS}}", (Protect-Xml $alias)).
  Replace("{{VERSION}}", $version).
  Replace("{{ARCH}}", $Arch)
[System.IO.File]::WriteAllText((Join-Path $stage "AppxManifest.xml"), $manifest, (New-Object System.Text.UTF8Encoding $false))

function Invoke-Tool([string]$name, [string[]]$arguments) {
  # Windows PowerShell treats anything a program writes to its error stream as a failure of its own
  # unless told otherwise; the exit code is what counts.
  $ErrorActionPreference = "Continue"
  $output = & (Join-Path $tools $name) @arguments 2>&1 | Out-String
  if ($LASTEXITCODE -ne 0) { throw "$name failed:`n$output" }
}

# The index that lets Windows pick the right size of each picture.
$priConfig = Join-Path $Out "priconfig-$Arch.xml"
Invoke-Tool "makepri.exe" @("createconfig", "/cf", $priConfig, "/dq", "en-US", "/pv", "10.0.0", "/o")
# By default the index is split into one file per screen scale, which only a bundle of packages
# can use. A single package needs everything in one index.
$config = [xml](Get-Content $priConfig -Raw)
foreach ($node in @($config.SelectNodes("//packaging"))) { $node.ParentNode.RemoveChild($node) | Out-Null }
$config.Save($priConfig)
Invoke-Tool "makepri.exe" @("new", "/pr", $stage, "/cf", $priConfig, "/mn", (Join-Path $stage "AppxManifest.xml"), "/of", (Join-Path $stage "resources.pri"), "/o")

$kind = if ($Test) { "test" } else { "store" }
$package = Join-Path $Out "LSCode-$($version)-$Arch-$kind.msix"
Invoke-Tool "makeappx.exe" @("pack", "/d", $stage, "/p", $package, "/o")

if ($Test) {
  $subject = $identity.publisher
  $cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object { $_.Subject -eq $subject -and $_.NotAfter -gt (Get-Date) } | Select-Object -First 1
  if (-not $cert) {
    $cert = New-SelfSignedCertificate -Type Custom -Subject $subject -KeyUsage DigitalSignature -FriendlyName "LS Code local test" `
      -CertStoreLocation "Cert:\CurrentUser\My" -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
  }
  Invoke-Tool "signtool.exe" @("sign", "/fd", "SHA256", "/sha1", $cert.Thumbprint, $package)
  $cer = Join-Path $Out "LSCode-local-test.cer"
  Export-Certificate -Cert $cert -FilePath $cer | Out-Null
  Write-Host "Test package: $package"
  Write-Host "To install it, open PowerShell as administrator once and run:"
  Write-Host "  Import-Certificate -FilePath `"$cer`" -CertStoreLocation Cert:\LocalMachine\TrustedPeople"
  Write-Host "then, in an ordinary PowerShell:"
  Write-Host "  Add-AppxPackage `"$package`""
  Write-Host "Remove it again with:  Get-AppxPackage $($identity.name) | Remove-AppxPackage"
} else {
  Write-Host "Store package: $package"
  if (-not $real) { Write-Warning "identity.json is missing, so this package carries stand-in names and the Store will refuse it. See identity.example.json." }
}
