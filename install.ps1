# agent-indicator installer for Windows (per-user, no admin rights needed).
#
#   Install / update:  irm https://raw.githubusercontent.com/soponium/agent-indicator/main/install.ps1 | iex
#   Uninstall:         & ([scriptblock]::Create((irm https://raw.githubusercontent.com/soponium/agent-indicator/main/install.ps1))) -Uninstall
#
# Downloads the latest release exe, verifies it against SHA256SUMS.txt, installs it to
# %LOCALAPPDATA%\Programs\agent-indicator, adds a Start menu shortcut, enables start at
# sign-in and launches it.
param([switch]$Uninstall, [switch]$NoAutostart)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Repo = 'soponium/agent-indicator'
$Dir = Join-Path $env:LOCALAPPDATA 'Programs\agent-indicator'
$Exe = Join-Path $Dir 'agent-indicator.exe'
$Lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Agent Indicator.lnk'
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

function Stop-Indicator {
    Get-Process agent-indicator -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $Exe } |
        ForEach-Object { $_.Kill(); $_.WaitForExit(5000) | Out-Null }
}

if ($Uninstall) {
    Stop-Indicator
    # Only our own entry: a copy elsewhere (e.g. a source build) may own the autostart value.
    $run = (Get-ItemProperty $RunKey -ErrorAction SilentlyContinue).AgentIndicator
    if ($run -and $run.Trim('"') -eq $Exe) {
        Remove-ItemProperty $RunKey -Name AgentIndicator
    }
    Remove-Item $Lnk -ErrorAction SilentlyContinue
    Remove-Item $Dir -Recurse -Force -ErrorAction SilentlyContinue
    Write-Host 'agent-indicator をアンインストールしました。'
    return
}

$release = Invoke-RestMethod "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ 'User-Agent' = 'agent-indicator-installer' }
$asset = $release.assets | Where-Object { $_.name -like 'agent-indicator-*-windows-x64.exe' } | Select-Object -First 1
$sums = $release.assets | Where-Object { $_.name -eq 'SHA256SUMS.txt' } | Select-Object -First 1
if (-not $asset -or -not $sums) { throw "リリース $($release.tag_name) に exe または SHA256SUMS.txt がありません" }

$tmp = Join-Path ([IO.Path]::GetTempPath()) "agent-indicator-$([guid]::NewGuid()).exe"
try {
    Write-Host "agent-indicator $($release.tag_name) をダウンロード中..."
    Invoke-WebRequest $asset.browser_download_url -OutFile $tmp -UseBasicParsing
    $expected = (Invoke-RestMethod $sums.browser_download_url -UseBasicParsing) -split "`n" |
        Where-Object { $_ -match "^([0-9a-fA-F]{64})\s+\*?$([regex]::Escape($asset.name))\s*$" } |
        ForEach-Object { $Matches[1] } | Select-Object -First 1
    if (-not $expected) { throw "SHA256SUMS.txt に $($asset.name) がありません" }
    $actual = (Get-FileHash $tmp -Algorithm SHA256).Hash
    if ($actual -ne $expected.ToUpper()) { throw "ハッシュが一致しません（期待 $expected / 実際 $actual）" }

    Stop-Indicator
    New-Item -ItemType Directory -Force $Dir | Out-Null
    Move-Item $tmp $Exe -Force
} finally {
    Remove-Item $tmp -ErrorAction SilentlyContinue
}

$shell = New-Object -ComObject WScript.Shell
$s = $shell.CreateShortcut($Lnk)
$s.TargetPath = $Exe
$s.WorkingDirectory = $Dir
$s.Description = 'AI agent rate-limit indicator'
$s.Save()

# Same value format as the app's own "Windows 起動時に開始" toggle, so the menu shows it checked.
if (-not $NoAutostart) {
    Set-ItemProperty $RunKey -Name AgentIndicator -Value "`"$Exe`""
}

Start-Process $Exe
Write-Host "インストールしました: $Exe"
Write-Host 'タスクトレイにアイコンが出ます（使用中の枠が無いエージェントは表示されません）。'
