param([Parameter(Mandatory=$true)][string]$Output)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../..").Path
# Runtime-only: exclude tests, build tools and other forks. Capture nearby Rust docs
# where the consumer explains a value, rather than inferring semantics from its name.
$rows=@{}
$paths=@('crates','apps/victory/src') | ForEach-Object { Get-ChildItem (Join-Path $root $_) -Recurse -Filter *.rs -File }
foreach($file in $paths | Sort-Object FullName) {
 $rel=$file.FullName.Substring($root.Length+1).Replace('\','/')
 if($rel -match '(^|/)(tests|examples|benches)/|(_tests|/tests)\.rs$|(^|/)build\.rs$'){continue}
 $lines=[IO.File]::ReadAllLines($file.FullName)
 for($i=0;$i -lt $lines.Length;$i++) {
  $line=$lines[$i]
  if($line -match '^\s*//'){continue}
  foreach($m in [regex]::Matches($line,'"(VICTORY_[A-Z][A-Z0-9_]+)"')){
   $key=$m.Groups[1].Value
   if($key -match '^VICTORY_TEST_'){continue}
   $consumer=$line -match 'var_os\(|\bvar\(|toggled!|asked_for!|switch::on\(|env_path\('
   $notes=@()
   if($consumer){for($j=$i-1;$j -ge [Math]::Max(0,$i-18);$j--){
    if($lines[$j] -match '^\s*//[/!]?\s*(.+)$'){$notes=@($Matches[1])+$notes}
    elseif($notes.Count -or $lines[$j] -match '^\s*$'){break}
   }}
   $note=($notes -join ' ').Replace('`','')
   if($note -notmatch [regex]::Escape($key)){$note=''}
   $score=([int]$consumer)*2+([int]($note.Length -gt 0))*4
   if(!$rows.ContainsKey($key) -or $rows[$key].Score -lt $score){$rows[$key]=@{Score=$score;Note=$note;Path=$rel;Line=$i+1}}
  }
 }
}
$tsv=foreach($k in ($rows.Keys | Sort-Object)) { "$k`t$($rows[$k].Path):$($rows[$k].Line)`t$($rows[$k].Note.Replace("`t",' '))" }
[IO.File]::WriteAllLines($Output,[string[]]$tsv,(New-Object Text.UTF8Encoding($false)))
