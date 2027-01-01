# Makes BuildMed's signing keys on the signing PC (docs/keys.md, "The ceremony").
# The command there checks this file first, then runs it with -Commit <commit> -DevelopmentVault <vault>.
# It checks that hub-keys.exe, in this folder, was built by GitHub from that commit on main, then runs it. The keys go
# straight into 1Password. Only public files are written, to a new folder on the desktop. -CheckOnly stops after the check.
[CmdletBinding(DefaultParameterSetName = 'Run')]
param(
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-f]{40}$')][string]$Commit,
    [Parameter(Mandatory, ParameterSetName = 'Run')][string]$DevelopmentVault,
    [Parameter(Mandatory, ParameterSetName = 'Check')][switch]$CheckOnly,
    [string]$Account,
    [string]$LaunchKey = 'launch-2026b',
    [string]$Out = (Join-Path ([Environment]::GetFolderPath('Desktop')) 'BuildMed public keys')
)
$ErrorActionPreference = 'Stop'

$needed = @{ gh = 'GitHub.cli' }
if (-not $CheckOnly) { $needed += @{ op = 'AgileBits.1Password.CLI'; age = 'FiloSottile.age' } }
foreach ($tool in $needed.Keys) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "'$tool' isn't installed. Run: winget install --exact --id $($needed[$tool])   then open a new window and start again."
    }
}

$exe = Join-Path $PSScriptRoot 'hub-keys.exe'
$check = @(
    'attestation', 'verify', $exe
    '--bundle', (Join-Path $PSScriptRoot 'attestation.jsonl')
    '--repo', 'BuildMed/hub'
    '--signer-workflow', 'BuildMed/hub/.github/workflows/key-tool.yml'
    '--source-ref', 'refs/heads/main'
    '--source-digest', $Commit
    '--deny-self-hosted-runners'
)
& gh @check
if ($LASTEXITCODE -ne 0) {
    throw "hub-keys.exe isn't the one GitHub built from commit $Commit. Don't run it, and tell the captain."
}
Write-Host "hub-keys.exe was built by GitHub from commit $Commit.`n"
if ($CheckOnly) { exit 0 }

$where = @('--development-vault', $DevelopmentVault)
if ($Account) { $where += @('--account', $Account) }
& $exe ceremony --out $Out @where --launch-key $LaunchKey --backup-key
if ($LASTEXITCODE -ne 0) { throw 'The ceremony did not finish. Read the message above.' }
Write-Host "`nNow testing every key once more, from 1Password.`n"
& $exe test --public (Join-Path $Out 'keys') @where
if ($LASTEXITCODE -ne 0) { throw 'A key failed its test. Tell the captain before anything uses these keys.' }
