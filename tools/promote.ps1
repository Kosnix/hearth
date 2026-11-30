# Passe une préversion (publiée avec release.ps1 -Test) à toutes les consoles : elle devient la version
# « latest » que lit le canal stable. Usage : tools\promote.ps1 0.1.0.27
param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = 'Stop'
gh release edit "v$Version" --repo Kosnix/hearth --prerelease=false --latest
if ($LASTEXITCODE) { throw "gh release edit : code $LASTEXITCODE" }
Write-Host "v$Version publiée pour toutes les consoles"