param([Parameter(Mandatory=$true)][string]$Output,[string]$Catalog)
$ErrorActionPreference='Stop'
$fw="$env:windir/Microsoft.NET/Framework64/v4.0.30319";$out=(Resolve-Path $Output).Path+'\VictoryLauncher.exe';$x=(Resolve-Path "$PSScriptRoot/Shell.xaml").Path
if(!(Test-Path (Join-Path $Output 'defaults.ini'))){Copy-Item "$PSScriptRoot/defaults.ini" $Output}
$icon=Join-Path $PSScriptRoot 'victory.ico';if(!(Test-Path -LiteralPath $icon -PathType Leaf)){throw "Required launcher icon missing: $icon"}
$iconArgs=@("/win32icon:$icon")
$gitRoot = git -C "$PSScriptRoot/../.." rev-parse --show-toplevel 2>$null
$revision = if ($LASTEXITCODE -eq 0 -and $gitRoot -and (Resolve-Path $gitRoot).Path -eq (Resolve-Path "$PSScriptRoot/../..").Path) { git -C "$PSScriptRoot/../.." rev-parse --short=8 HEAD } else { 'Local build' }
$revisionFile=Join-Path ([IO.Path]::GetTempPath()) ("victory-revision-"+[guid]::NewGuid().ToString("N")+".txt")
$temporary=!$Catalog
if($temporary){$Catalog=Join-Path ([IO.Path]::GetTempPath()) ("victory-settings-"+[guid]::NewGuid().ToString("N")+".tsv")}
try {
[IO.File]::WriteAllText($revisionFile,$revision)
if($temporary){& "$PSScriptRoot/SettingsCatalog.ps1" -Output $Catalog}
$Catalog=(Resolve-Path -LiteralPath $Catalog).Path
& "$fw/csc.exe" "/codepage:65001" "/resource:$catalog,settings.tsv" "/resource:$revisionFile,build-revision.txt" @iconArgs /nologo /optimize+ /platform:x64 /target:winexe /r:System.Xaml.dll /r:System.Windows.Forms.dll /r:System.Drawing.dll /r:System.Xml.Linq.dll /r:System.IO.Compression.dll "/r:$fw/WPF/PresentationFramework.dll" "/r:$fw/WPF/WindowsBase.dll" "/r:$fw/WPF/PresentationCore.dll" "/resource:$x,Shell.xaml" "/resource:$PSScriptRoot/SaveHistory.xaml,SaveHistory.xaml" "/resource:$PSScriptRoot/Balanced.xml,Balanced.xml" "/resource:$PSScriptRoot/Quality.xml,Quality.xml" "/out:$out" (Get-ChildItem "$PSScriptRoot/*.cs").FullName
$result=$LASTEXITCODE
} finally { Remove-Item -LiteralPath $revisionFile -ErrorAction SilentlyContinue; if($temporary){Remove-Item -LiteralPath $Catalog -ErrorAction SilentlyContinue} }
exit $result
