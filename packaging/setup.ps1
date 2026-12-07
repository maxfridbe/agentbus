<#
  Sets up the agent bus panel on this Windows PC and starts it. Run it from the unzipped folder (or setup.cmd).

    .\setup.ps1                       asks for what it needs
    .\setup.ps1 -From me@node1        copy the bus's three files over ssh from a broker machine
    .\setup.ps1 -Space work           open on the WORK side (or: personal)
    .\setup.ps1 -Name officepc        show up as panel.officepc (default: the computer's name)

  The three files (credentials, signing.key, nodes) can also sit in a "config" folder beside this script instead of
  coming over ssh. They are the bus's secrets: whoever has them can read and send on it.
#>
param(
    [string]$From,
    [ValidateSet('work', 'personal')][string]$Space,
    [string]$Name,
    [switch]$NoRun
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$app = Join-Path $env:LOCALAPPDATA 'agentbus'
$bus = Join-Path $env:USERPROFILE '.config\rabbitmq'
$files = 'credentials', 'signing.key', 'nodes'
function Save-Text($path, $text) { [IO.File]::WriteAllText($path, $text) }   # no byte order mark

# 1. the program
if (-not (Test-Path (Join-Path $here 'agents-widget.exe'))) { throw "agents-widget.exe is not beside this script: unzip the whole download first" }
New-Item -ItemType Directory -Force $app, $bus | Out-Null
if ((Resolve-Path $here).Path -ne (Resolve-Path $app).Path) {
    Get-Process agents-widget -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$app\*" } | Stop-Process -Force
    Copy-Item (Join-Path $here '*.exe'), (Join-Path $here '*.dll') $app -Force
    if (Test-Path (Join-Path $here 'VERSION')) { Copy-Item (Join-Path $here 'VERSION') $app -Force }
    foreach ($d in 'fonts', 'licenses') { if (Test-Path (Join-Path $here $d)) { Copy-Item (Join-Path $here $d) $app -Recurse -Force } }
}
Get-ChildItem $app -Recurse -File | Unblock-File
Write-Host "Panel installed in $app"

# 2. the bus's files
$beside = Join-Path $here 'config'
if (Test-Path (Join-Path $beside 'space-only')) {
    # work only: the work login and key; whatever personal secrets an earlier setup left here are removed
    $files = 'credentials', 'signing.work.key', 'nodes', 'space-only'
    foreach ($f in $files) { Copy-Item (Join-Path $beside $f) $bus -Force }
    Remove-Item (Join-Path $bus 'signing.key') -Force -ErrorAction SilentlyContinue
    Remove-Item (Join-Path $env:USERPROFILE '.cache\agent-inbox\*.jsonl') -Force -ErrorAction SilentlyContinue
    Write-Host "Bus files copied from $beside (work only)"
}
elseif (Test-Path (Join-Path $beside 'credentials')) {
    foreach ($f in $files) { Copy-Item (Join-Path $beside $f) $bus -Force }
    Write-Host "Bus files copied from $beside"
}
if (Test-Path (Join-Path $bus 'space-only')) { $files = 'credentials', 'signing.work.key', 'nodes'; $Space = 'work' }
$missing = $files | Where-Object { -not (Test-Path (Join-Path $bus $_)) }
if ($From -or $missing) {
    if (-not $From) { $From = Read-Host "ssh login of a machine already on the bus (user@host)" }
    if (-not $From) { throw "no bus files: put $($files -join ', ') in $bus, or run again with -From user@host" }
    if (-not (Get-Command scp -ErrorAction SilentlyContinue)) { throw "no scp: add 'OpenSSH Client' in Settings > Optional features" }
    $remote = $files | ForEach-Object { "${From}:.config/rabbitmq/$_" }
    & scp @remote "$bus\"
    if ($LASTEXITCODE -ne 0) { throw "scp from $From failed" }
    Write-Host "Bus files copied from $From"
}
if ($Name) { Save-Text (Join-Path $bus 'host-label') $Name.ToLower() }

# 3. does a broker answer from here?
$cred = @{}
Get-Content (Join-Path $bus 'credentials') | ForEach-Object { if ($_ -match '^(RMQ_USER|RMQ_PASS)=(.*)$') { $cred[$Matches[1]] = $Matches[2] } }
$auth = @{ Authorization = 'Basic ' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes("$($cred.RMQ_USER):$($cred.RMQ_PASS)")) }
$found = $null
foreach ($line in Get-Content (Join-Path $bus 'nodes')) {
    $part = $line.Trim() -split '\s+'
    if ($part.Count -ne 2 -or $part[0].StartsWith('#')) { continue }
    try {
        Invoke-WebRequest -UseBasicParsing -TimeoutSec 4 -Headers $auth "http://$($part[1]):15672/api/overview" | Out-Null
        $found = $part[0]; break
    } catch { }
}
if ($found) { Write-Host "The bus answers ($found)" }
else { Write-Warning "No broker answers on port 15672. Is this PC on the same network (or Tailscale) as the bus? The panel will keep trying." }

# 4. which side it opens on
if ($Space) {
    $dir = Join-Path $env:USERPROFILE '.config\agents-widget'
    New-Item -ItemType Directory -Force $dir | Out-Null
    $path = Join-Path $dir 'settings.json'
    $s = if (Test-Path $path) { Get-Content $path -Raw | ConvertFrom-Json } else { [pscustomobject]@{} }
    $s | Add-Member -NotePropertyName space -NotePropertyValue $Space -Force
    Save-Text $path ($s | ConvertTo-Json -Compress)
}

# 5. shortcuts, and run it
$shell = New-Object -ComObject WScript.Shell
foreach ($folder in [Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('Desktop')) {
    $link = $shell.CreateShortcut((Join-Path $folder 'Agent bus.lnk'))
    $link.TargetPath = Join-Path $app 'agents-widget.exe'
    $link.WorkingDirectory = $app
    $link.Save()
}
Write-Host "Shortcuts: 'Agent bus' on the desktop and in the Start menu"
if (-not $NoRun) { Start-Process (Join-Path $app 'agents-widget.exe') -WorkingDirectory $app }
