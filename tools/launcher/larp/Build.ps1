param([Parameter(Mandatory=$true)][string]$Output,[Parameter(Mandatory=$true)][string]$Runtime,[string]$Archive)
$ErrorActionPreference='Stop'
$Output=[IO.Path]::GetFullPath($Output)
$Runtime=(Resolve-Path -LiteralPath $Runtime).Path
if($Archive){
    $Archive=[IO.Path]::GetFullPath($Archive)
    if([IO.Path]::GetExtension($Archive) -ne '.zip' -or (Test-Path -LiteralPath $Archive)){throw 'Choose a new ZIP file for Archive'}
    if(Test-Path -LiteralPath $Output){throw 'Use a new output folder when generating a ZIP'}
}
foreach($name in 'larp.exe','shader-replace','LARP-LICENSE'){
    if(!(Test-Path -LiteralPath (Join-Path $Runtime $name))){throw "Missing runtime component: $name"}
}
$bin=Join-Path $Output 'runtime'
if(Test-Path -LiteralPath $bin){throw "Use a new output folder (runtime already present): $Output"}
New-Item -ItemType Directory -Path $Output -Force | Out-Null
New-Item -ItemType Directory -Path $bin | Out-Null
$srcShaders=Join-Path $Runtime 'shader-replace'
$dstShaders=Join-Path $bin 'shader-replace'
if((Get-Item -LiteralPath $srcShaders).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Linked replacement shader folder is not allowed'}
$shaderFiles=@(Get-ChildItem -LiteralPath $srcShaders -Force -Recurse)
if(!$shaderFiles.Count){throw 'No replacement shaders found'}
New-Item -ItemType Directory -Path $dstShaders | Out-Null
foreach($f in $shaderFiles){
    $rel=[IO.Path]::GetRelativePath($srcShaders,$f.FullName).Replace('\','/')
    if($f.Attributes -band [IO.FileAttributes]::ReparsePoint){throw "Linked replacement shader entry: $rel"}
    # The build's own record (locks and the generated manifest) is not shipped.
    if($rel -eq '.build-state' -or $rel.StartsWith('.build-state/')){continue}
    if($f.PSIsContainer){
            if($rel -notin @('heap-2097152','intel','intel/heap-2097152','nvidia-od','nvidia-od/heap-2097152','rt-counts','rt-counts/heap-2097152','fast','fast/heap-2097152','finite-decals','finite-decals/heap-2097152')){throw "Unexpected replacement shader folder: $rel"}
        } else {
            if($rel -notmatch '^(nvidia-od/|rt-counts/|intel/|fast/|finite-decals/)?(heap-2097152/)?[a-f0-9]{16}\.[a-z]+\.(dxil|interface|views)$'){throw "Unexpected replacement shader file: $rel"}
        $dest=Join-Path $dstShaders $rel
        New-Item -ItemType Directory -Path (Split-Path $dest) -Force | Out-Null
        Copy-Item -LiteralPath $f.FullName -Destination $dest
    }
}
foreach($name in 'larp.exe','LARP-LICENSE'){Copy-Item -LiteralPath (Join-Path $Runtime $name) -Destination $bin}
$root=Split-Path $PSScriptRoot
$rev=Join-Path ([IO.Path]::GetTempPath()) ('nightdrive-revision-'+[Guid]::NewGuid().ToString('N'))
$manifest=$rev+'.payload'
try {
    $revision=git -C $root rev-parse --short=8 HEAD
    if($LASTEXITCODE){throw 'Cannot read launcher revision'}
    [IO.File]::WriteAllText($rev,"$revision / larp 989b83495")
    $rows=Get-ChildItem -LiteralPath $bin -File -Recurse | Sort-Object FullName | ForEach-Object {
        (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash+' '+[IO.Path]::GetRelativePath($bin,$_.FullName).Replace('\','/')
    }
    [IO.File]::WriteAllText($manifest,($rows -join "`n"))

    # Publish with the .NET SDK. Single-file settings live in the project file; the
    # result is one self-contained win-x64 executable, so a player needs no .NET
    # runtime installed. WPF requires the bundle to extract to disk at startup on
    # .NET 11 (see the note in NightDriveLauncher.csproj).
    $project=Join-Path $PSScriptRoot 'NightDriveLauncher.csproj'
    $staging=Join-Path ([IO.Path]::GetTempPath()) ('nightdrive-publish-'+[Guid]::NewGuid().ToString('N'))
    try {
        & dotnet publish $project -c Release -r win-x64 --self-contained true `
            -p:RevisionFile=$rev -p:PayloadManifest=$manifest `
            -p:BaseIntermediateOutputPath="$staging/obj/" -p:MSBuildProjectExtensionsPath="$staging/obj/" `
            -p:BaseOutputPath="$staging/bin/" -o $staging --nologo -v quiet 2>&1 | Where-Object { $_ -notmatch 'NETSDK1244' }
        if($LASTEXITCODE){throw 'Launcher compilation failed'}
        $exe=Join-Path $staging 'VictoryLauncher.exe'
        if(!(Test-Path -LiteralPath $exe)){throw "Launcher executable was not produced in the publish folder"}
        # A single-file publish must leave exactly one file; anything else means the
        # bundle silently reverted to a folder layout and would ship 260 DLLs.
        $extra=@(Get-ChildItem -LiteralPath $staging -File | Where-Object { $_.Name -ne 'VictoryLauncher.exe' })
        if($extra.Count){throw "Single-file publish produced extra files: $($extra.Name -join ', ')"}
        Copy-Item -LiteralPath $exe -Destination (Join-Path $Output 'VictoryLauncher.exe')
    } finally { Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue }

    if($Archive){[IO.Compression.ZipFile]::CreateFromDirectory($Output,$Archive,[IO.Compression.CompressionLevel]::Optimal,$false)}
} finally { Remove-Item -LiteralPath $rev,$manifest -ErrorAction SilentlyContinue }
