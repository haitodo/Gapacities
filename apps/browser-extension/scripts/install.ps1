$ErrorActionPreference = "Stop"

$ExtDir = Split-Path -Parent $PSScriptRoot
$ReleaseDir = Join-Path $ExtDir "release"
$CrxPath = Join-Path $ReleaseDir "gapacities-clipper.crx"
$IdFile = Join-Path $ReleaseDir "extension-id.txt"

Write-Host "======================================================================"
Write-Host "   Gapacities Clipper - ローカル CRX 手動インストールガイド"
Write-Host "======================================================================"
Write-Host ""

if (-not (Test-Path $CrxPath) -or -not (Test-Path $IdFile)) {
    Write-Host "[エラー] release\gapacities-clipper.crx が見つかりません。" -ForegroundColor Red
    Write-Host "先に package.bat を実行して CRX パッケージを生成してください。"
    exit 1
}

$ExtensionId = (Get-Content -Raw -Path $IdFile).Trim().ToLower()

Write-Host "このスクリプトはレジストリを変更しません。以下の手順で手動設定してください。" -ForegroundColor Cyan
Write-Host ""
Write-Host "Extension ID : $ExtensionId"
Write-Host "CRX ファイル : $CrxPath"
Write-Host ""
Write-Host "----------------------------------------------------------------------"
Write-Host "手順 1: レジストリの ExtensionInstallAllowlist に Extension ID を手動追加"
Write-Host "----------------------------------------------------------------------"
Write-Host "レジストリエディタ (regedit) を管理者として開き、利用するブラウザの"
Write-Host "以下のキーに文字列値 (REG_SZ) を追加してください（既存の番号と重複しない連番）:"
Write-Host ""
Write-Host "  [Chrome]"
Write-Host "    HKLM\SOFTWARE\Policies\Google\Chrome\ExtensionInstallAllowlist"
Write-Host ""
Write-Host "  [Edge]"
Write-Host "    HKLM\SOFTWARE\Policies\Microsoft\Edge\ExtensionInstallAllowlist"
Write-Host ""
Write-Host "  追加する値:"
Write-Host "    名前 : 空いている連番（例: 1, 2, 3 ...）"
Write-Host "    種類 : REG_SZ"
Write-Host "    データ: $ExtensionId"
Write-Host ""
Write-Host "----------------------------------------------------------------------"
Write-Host "手順 2: ブラウザへ CRX をインストール"
Write-Host "----------------------------------------------------------------------"
Write-Host "1. ブラウザを再起動してポリシーを反映します。"
Write-Host "2. chrome://extensions または edge://extensions を開き、デベロッパーモードを ON にします。"
Write-Host "3. 以下の CRX ファイルを画面にドラッグ＆ドロップしてインストールします:"
Write-Host "   $CrxPath"
Write-Host ""
Write-Host "----------------------------------------------------------------------"
Write-Host "手順 3: Gapacities 本体の設定"
Write-Host "----------------------------------------------------------------------"
Write-Host "Gapacities 本体の「設定 → ブラウザ拡張」で Extension ID ($ExtensionId) を登録してください。"
Write-Host ""
Read-Host "Enter キーで終了します"
