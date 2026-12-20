#requires -Version 7.0
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$map=[System.Collections.Generic.Dictionary[string,object]]::new([StringComparer]::OrdinalIgnoreCase)
$ui=[System.Text.Json.JsonDocument]::Parse([IO.File]::ReadAllText("$root/assets/classification.json"))
$core=[System.Text.Json.JsonDocument]::Parse([IO.File]::ReadAllText("$root/assets/audio/Catalog/apps.json"))
try {
    foreach($row in $ui.RootElement.EnumerateObject()){$map.Add($row.Name,$row.Value)}
    $games=[IO.File]::ReadAllBytes("$root/assets/audio/Catalog/games.bin")
    if(!$games.Length -or $games.Length%16){throw 'Invalid games.bin'}
    $hashes=[Collections.Generic.HashSet[string]]::new()
    for($i=0;$i -lt $games.Length;$i+=16){
        if(!$hashes.Add([Convert]::ToHexString($games,$i,16))){throw "Repeated game fingerprint at $i"}
    }
    $total=$map.Count
    foreach($group in $core.RootElement.EnumerateObject()){
        if($group.Name -notin 'game','chat','media','browser','smart','aux1','aux2'){throw $group.Name}
        foreach($app in $group.Value.EnumerateObject()){
            foreach($alias in $app.Value.GetString().Split('|')){
                $exe="$alias.exe"
                $entry=$map[$exe]
                if(!$entry -or $entry[0].GetString() -cne $app.Name -or $entry[1].GetString() -cne $group.Name){throw "Route mismatch $exe"}
                [void]$map.Remove($exe)
            }
        }
    }
    foreach($exe in $map.Keys){
        $digest=[Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($exe.ToLowerInvariant()))
        if($map[$exe][1].GetString() -ne 'game' -or !$hashes.Contains([Convert]::ToHexString($digest,0,16))){throw "Unverified $exe"}
    }
    "Catalog OK: $total entries, $($hashes.Count) fingerprints"
} finally {$ui.Dispose();$core.Dispose()}
