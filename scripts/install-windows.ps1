param(
    [switch]$FromSource,
    [switch]$Uninstall,
    [switch]$NoDesktopShortcut
)

$ErrorActionPreference = "Stop"

$Repo = "br3ldDEV/ClearWave"
$InstallDir = Join-Path $env:LOCALAPPDATA "ClearWave"
$ExePath = Join-Path $InstallDir "clearwave.exe"
$StartMenuShortcut = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\ClearWave.lnk"
$DesktopShortcut = Join-Path ([Environment]::GetFolderPath("Desktop")) "ClearWave.lnk"
$UninstallRegPath = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ClearWave"

function Write-Info($msg) { Write-Host "[ClearWave] $msg" -ForegroundColor Cyan }
function Write-Warn($msg) { Write-Host "[ClearWave] $msg" -ForegroundColor Yellow }
function Get-CargoVersion($CargoTomlPath) {
    if ($CargoTomlPath -and (Test-Path $CargoTomlPath)) {
        $inPackage = $false
        foreach ($line in (Get-Content -Path $CargoTomlPath -ErrorAction SilentlyContinue)) {
            $trimmed = $line.Trim()
            if ($trimmed -match '^\[(.+)\]$') {
                $inPackage = ($Matches[1] -eq 'package')
                continue
            }
            if ($inPackage -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
                return $Matches[1]
            }
        }
    }
    return $null
}

if ($Uninstall) {
    Write-Info "Удаление ClearWave..."
    Get-Process -Name "clearwave" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $StartMenuShortcut -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $DesktopShortcut -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $InstallDir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $UninstallRegPath -Force -ErrorAction SilentlyContinue
    Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "ClearWave" -ErrorAction SilentlyContinue
    Write-Info "ClearWave успешно удалён."
    exit 0
}

New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

$LocalExe = $null
if ($PSScriptRoot) {
    $Candidate = Join-Path (Split-Path -Parent $PSScriptRoot) "target\release\clearwave.exe"
    if (Test-Path $Candidate) {
        $LocalExe = $Candidate
    }
}

$Installed = $false
$InstalledVersion = "1.4.2"

# 1. Use local release binary if running from source tree
if (-not $FromSource -and $LocalExe) {
    Write-Info "Копирование локальной сборки $LocalExe..."
    Copy-Item -Path $LocalExe -Destination $ExePath -Force
    $LocalCargoVer = Get-CargoVersion (Join-Path (Split-Path -Parent $PSScriptRoot) "Cargo.toml")
    if ($LocalCargoVer) { $InstalledVersion = $LocalCargoVer }
    $Installed = $true
}

# 2. Try downloading latest prebuilt binary from GitHub Releases
if (-not $Installed -and -not $FromSource) {
    try {
        Write-Info "Поиск последнего релиза ClearWave на GitHub..."
        $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "ClearWave-Installer" }
        $Asset = $Release.assets | Where-Object { $_.name -like "*clearwave*.exe" } | Select-Object -First 1
        if ($Asset) {
            if ($Release.tag_name) {
                $InstalledVersion = ($Release.tag_name -replace '^[vV]', '')
            }
            Write-Info "Загрузка $($Asset.name)..."
            Invoke-WebRequest -Uri $Asset.browser_download_url -OutFile $ExePath
            $Installed = $true
        }
    } catch {
        Write-Warn "Готовый релиз пока недоступен — пробуем сборку из исходников..."
    }
}

# 3. Fallback: build from source via Cargo
if (-not $Installed) {
    $CargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $CargoCmd -and (Test-Path "$env:USERPROFILE\.cargo\bin\cargo.exe")) {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
        $CargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    }
    if (-not $CargoCmd) {
        throw "Не найден ни готовый релиз на GitHub, ни компилятор Rust (cargo). Установите Rust с https://rustup.rs или скачайте clearwave.exe из Releases."
    }

    $SrcDir = if ($PSScriptRoot -and (Test-Path (Join-Path (Split-Path -Parent $PSScriptRoot) "Cargo.toml"))) {
        Split-Path -Parent $PSScriptRoot
    } else {
        $TmpClone = Join-Path $env:TEMP "ClearWave-src"
        Remove-Item -Path $TmpClone -Recurse -Force -ErrorAction SilentlyContinue
        Write-Info "Клонирование $Repo..."
        git clone --depth 1 "https://github.com/$Repo.git" $TmpClone
        $TmpClone
    }

    $SrcCargoVer = Get-CargoVersion (Join-Path $SrcDir "Cargo.toml")
    if ($SrcCargoVer) { $InstalledVersion = $SrcCargoVer }

    Write-Info "Сборка ClearWave (release)..."
    Push-Location $SrcDir
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "Сборка Cargo завершилась с ошибкой." }
        Copy-Item -Path (Join-Path $SrcDir "target\release\clearwave.exe") -Destination $ExePath -Force
    } finally {
        Pop-Location
    }
}

# Verify DSP self-test
Write-Info "Проверка DSP-движков..."
& $ExePath --selftest
$SelftestExit = $LASTEXITCODE
Remove-Item -Path "selftest.log" -ErrorAction SilentlyContinue
if ($SelftestExit -ne 0) {
    throw "DSP self-test завершился с ошибкой (код $SelftestExit)."
}

# Create Start Menu & Desktop shortcuts
$Wsh = New-Object -ComObject WScript.Shell
$Sc = $Wsh.CreateShortcut($StartMenuShortcut)
$Sc.TargetPath = $ExePath
$Sc.WorkingDirectory = $InstallDir
$Sc.Description = "ClearWave — AI Microphone Noise Suppression"
$Sc.IconLocation = "$ExePath,0"
$Sc.Save()

if (-not $NoDesktopShortcut) {
    $Dsc = $Wsh.CreateShortcut($DesktopShortcut)
    $Dsc.TargetPath = $ExePath
    $Dsc.WorkingDirectory = $InstallDir
    $Dsc.Description = "ClearWave — AI Microphone Noise Suppression"
    $Dsc.IconLocation = "$ExePath,0"
    $Dsc.Save()
}

# Save uninstaller and register in Windows Installed Apps (per-user, no admin required)
$UninstallerPath = Join-Path $InstallDir "uninstall.ps1"
$EscStartMenu = $StartMenuShortcut.Replace("'", "''")
$EscDesktop = $DesktopShortcut.Replace("'", "''")
$EscUninstallReg = $UninstallRegPath.Replace("'", "''")
$EscInstallDir = $InstallDir.Replace("'", "''")
@"
Get-Process -Name "clearwave" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath '$EscStartMenu' -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath '$EscDesktop' -Force -ErrorAction SilentlyContinue
Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'ClearWave' -ErrorAction SilentlyContinue
Remove-Item -LiteralPath '$EscUninstallReg' -Force -ErrorAction SilentlyContinue
Start-Process powershell -WindowStyle Hidden -ArgumentList '-NoProfile', '-Command', "Start-Sleep 1; Remove-Item -LiteralPath '$EscInstallDir' -Recurse -Force -ErrorAction SilentlyContinue"
"@ | Set-Content -Path $UninstallerPath -Encoding UTF8

New-Item -Path $UninstallRegPath -Force | Out-Null
Set-ItemProperty -Path $UninstallRegPath -Name "DisplayName" -Value "ClearWave"
Set-ItemProperty -Path $UninstallRegPath -Name "DisplayIcon" -Value "$ExePath,0"
Set-ItemProperty -Path $UninstallRegPath -Name "Publisher" -Value "br3ldDEV"
Set-ItemProperty -Path $UninstallRegPath -Name "DisplayVersion" -Value $InstalledVersion
Set-ItemProperty -Path $UninstallRegPath -Name "InstallLocation" -Value $InstallDir
Set-ItemProperty -Path $UninstallRegPath -Name "UninstallString" -Value "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$UninstallerPath`""
Set-ItemProperty -Path $UninstallRegPath -Name "NoModify" -Value 1 -Type DWord
Set-ItemProperty -Path $UninstallRegPath -Name "NoRepair" -Value 1 -Type DWord

# Check VB-CABLE presence
$HasVbCable = Get-CimInstance Win32_SoundDevice -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match "VB-Audio|CABLE" }

Write-Host ""
Write-Info "ClearWave успешно установлен в $InstallDir!"
Write-Host "  Ярлык в меню «Пуск»: $StartMenuShortcut"
if (-not $NoDesktopShortcut) {
    Write-Host "  Ярлык на рабочем столе: $DesktopShortcut"
}
if (-not $HasVbCable) {
    Write-Warn "VB-CABLE не обнаружен — установите его с https://vb-audio.com/Cable/ для передачи очищенного звука в Discord / OBS."
}
