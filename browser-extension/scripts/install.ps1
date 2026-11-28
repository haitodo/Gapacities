$ErrorActionPreference = "Stop"

$ExtDir = Split-Path -Parent $PSScriptRoot
$ReleaseDir = Join-Path $ExtDir "release"
$CrxPath = Join-Path $ReleaseDir "gapacities-clipper.crx"
$UpdateXmlPath = Join-Path $ReleaseDir "update.xml"
$IdFile = Join-Path $ReleaseDir "extension-id.txt"

Write-Host "======================================================================"
Write-Host "   Gapacities Clipper - ローカル CRX インストール / アンインストール"
Write-Host "======================================================================"
Write-Host ""

if (-not (Test-Path $CrxPath) -or -not (Test-Path $IdFile)) {
    Write-Host "[エラー] release\gapacities-clipper.crx が見つかりません。" -ForegroundColor Red
    Write-Host "先に package.bat を実行して CRX パッケージを生成してください。"
    exit 1
}

$ExtensionId = (Get-Content -Raw -Path $IdFile).Trim().ToLower()
$UpdateXmlUrl = "file:///" + ($UpdateXmlPath -replace "\\", "/")

# Check Administrator elevation (required for HKLM Chrome/Edge Extension policies)
$CurrentIdentity = [Security.Principal.WindowsIdentity]::GetCurrent()
$Principal = New-Object Security.Principal.WindowsPrincipal($CurrentIdentity)
if (-not $Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "Chrome / Edge のローカル CRX インストールポリシー登録には管理者権限が必要です。"
    Write-Host "管理者権限で再起動しています..."
    Start-Process powershell.exe -Verb RunAs -ArgumentList @(
        "-NoProfile",
        "-ExecutionPolicy", "Bypass",
        "-File", "`"$PSCommandPath`""
    )
    exit 0
}

Write-Host "Extension ID : $ExtensionId"
Write-Host "CRX          : $CrxPath"
Write-Host ""
Write-Host "実行する操作を選択してください:"
Write-Host "  [1] Chrome と Edge にインストール"
Write-Host "  [2] Chrome のみにインストール"
Write-Host "  [3] Edge のみにインストール"
Write-Host "  [4] アンインストール（ポリシー登録を削除）"
$Choice = Read-Host "番号を入力 (1-4)"

function Install-BrowserPolicy {
    param([string]$PolicyRoot, [string]$BrowserLabel)

    $AllowPath = Join-Path $PolicyRoot "ExtensionInstallAllowlist"
    $ForcePath = Join-Path $PolicyRoot "ExtensionInstallForcelist"
    $SourcesPath = Join-Path $PolicyRoot "ExtensionInstallSources"

    New-Item -Path $AllowPath -Force | Out-Null
    New-Item -Path $ForcePath -Force | Out-Null
    New-Item -Path $SourcesPath -Force | Out-Null

    $ForceValue = "$ExtensionId;$UpdateXmlUrl"

    # Remove existing entries for this Extension ID before re-adding cleanly
    foreach ($RegPath in @($AllowPath, $ForcePath)) {
        $Props = Get-ItemProperty -Path $RegPath -ErrorAction SilentlyContinue
        if ($Props) {
            foreach ($p in $Props.PSObject.Properties) {
                if ($p.Name -match '^\d+$' -and ($p.Value -eq $ExtensionId -or $p.Value -like "$ExtensionId;*")) {
                    Remove-ItemProperty -Path $RegPath -Name $p.Name -ErrorAction SilentlyContinue
                }
            }
        }
    }

    # Find next available numeric slot
    function Get-NextSlot([string]$Path) {
        $Props = Get-ItemProperty -Path $Path -ErrorAction SilentlyContinue
        $Max = 0
        if ($Props) {
            foreach ($p in $Props.PSObject.Properties) {
                if ($p.Name -match '^\d+$') {
                    $n = [int]$p.Name
                    if ($n -gt $Max) { $Max = $n }
                }
            }
        }
        return ($Max + 1).ToString()
    }

    $AllowSlot = Get-NextSlot $AllowPath
    $ForceSlot = Get-NextSlot $ForcePath
    Set-ItemProperty -Path $AllowPath -Name $AllowSlot -Value $ExtensionId -Type String
    Set-ItemProperty -Path $ForcePath -Name $ForceSlot -Value $ForceValue -Type String

    Write-Host "[OK] $BrowserLabel にローカル CRX ポリシーを登録しました。" -ForegroundColor Green
}

function Uninstall-BrowserPolicy {
    param([string]$PolicyRoot, [string]$BrowserLabel)

    foreach ($Sub in @("ExtensionInstallAllowlist", "ExtensionInstallForcelist")) {
        $RegPath = Join-Path $PolicyRoot $Sub
        $Props = Get-ItemProperty -Path $RegPath -ErrorAction SilentlyContinue
        if ($Props) {
            foreach ($p in $Props.PSObject.Properties) {
                if ($p.Name -match '^\d+$' -and ($p.Value -eq $ExtensionId -or $p.Value -like "$ExtensionId;*")) {
                    Remove-ItemProperty -Path $RegPath -Name $p.Name -ErrorAction SilentlyContinue
                }
            }
        }
    }
    Write-Host "[OK] $BrowserLabel のポリシー登録を削除しました。" -ForegroundColor Yellow
}

$ChromeRoot = "HKLM:\SOFTWARE\Policies\Google\Chrome"
$EdgeRoot = "HKLM:\SOFTWARE\Policies\Microsoft\Edge"

switch ($Choice) {
    "1" {
        Install-BrowserPolicy $ChromeRoot "Google Chrome"
        Install-BrowserPolicy $EdgeRoot "Microsoft Edge"
    }
    "2" {
        Install-BrowserPolicy $ChromeRoot "Google Chrome"
    }
    "3" {
        Install-BrowserPolicy $EdgeRoot "Microsoft Edge"
    }
    "4" {
        Uninstall-BrowserPolicy $ChromeRoot "Google Chrome"
        Uninstall-BrowserPolicy $EdgeRoot "Microsoft Edge"
    }
    default {
        Write-Host "キャンセルしました。"
        exit 0
    }
}

Write-Host ""
Write-Host "ブラウザを再起動すると反映されます。"
Write-Host "※ Gapacities 本体の「設定 → ブラウザ拡張」で Extension ID ($ExtensionId) を登録してください。"
Write-Host ""
Read-Host "Enter キーで終了します"
