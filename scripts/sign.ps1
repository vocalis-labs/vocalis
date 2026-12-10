<#
  Signs a Vocalis build with your code-signing certificate.

  Tauri calls this for the app exe and for the installer when
  bundle.windows.signCommand in src-tauri/tauri.conf.json is set to:
    "signCommand": "powershell -NoProfile -ExecutionPolicy Bypass -File ../scripts/sign.ps1 %1"

  Pick ONE method through environment variables (never put secrets in files):

  1. Certificate in the Windows certificate store (OV certificate on a USB
     token or in the store):
       $env:VOCALIS_CERT_THUMBPRINT = "<40 hex characters>"

  2. Azure Artifact Signing (formerly Trusted Signing). Organizations in the
     US, Canada, EU, UK and some other countries; individuals only in the
     US and Canada:
       $env:VOCALIS_AZURE_METADATA = "C:\path\metadata.json"   # Endpoint, CodeSigningAccountName, CertificateProfileName
       $env:VOCALIS_AZURE_DLIB     = "C:\path\Azure.CodeSigning.Dlib.dll"
     and sign in first with `az login` (or set the AZURE_* service principal variables).

  With neither set the build is left unsigned and a warning is printed.
#>
param([Parameter(Mandatory = $true)][string]$File)

$ErrorActionPreference = 'Stop'
$timestamp = 'http://timestamp.digicert.com'

function Find-SignTool {
  $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
  $tool = Get-ChildItem -Path $kits -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match '\\x64\\' } |
    Sort-Object FullName -Descending | Select-Object -First 1
  if (-not $tool) { throw 'signtool.exe not found. Install the Windows SDK (Signing Tools).' }
  $tool.FullName
}

if ($env:VOCALIS_CERT_THUMBPRINT) {
  $signtool = Find-SignTool
  & $signtool sign /fd sha256 /td sha256 /tr $timestamp /sha1 $env:VOCALIS_CERT_THUMBPRINT /d 'Vocalis' $File
  if ($LASTEXITCODE -ne 0) { throw "signtool failed ($LASTEXITCODE)" }
}
elseif ($env:VOCALIS_AZURE_METADATA -and $env:VOCALIS_AZURE_DLIB) {
  $signtool = Find-SignTool
  & $signtool sign /fd sha256 /td sha256 /tr 'http://timestamp.acs.microsoft.com' /dlib $env:VOCALIS_AZURE_DLIB /dmdf $env:VOCALIS_AZURE_METADATA /d 'Vocalis' $File
  if ($LASTEXITCODE -ne 0) { throw "signtool (Artifact Signing) failed ($LASTEXITCODE)" }
}
else {
  Write-Warning "Not signed: set VOCALIS_CERT_THUMBPRINT or the VOCALIS_AZURE_* variables. $File"
  exit 0
}

$sig = Get-AuthenticodeSignature -FilePath $File
if ($sig.Status -ne 'Valid') { throw "Signature check failed: $($sig.Status) $File" }
Write-Host "Signed: $File ($($sig.SignerCertificate.Subject))"
