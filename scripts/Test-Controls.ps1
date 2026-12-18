#requires -Version 7.0
# UI only. No audio host, no Windows endpoints, no user profiles.
param([Parameter(Mandatory)][string]$Package,[string]$Screenshots,[switch]$Patches,[switch]$Display,[switch]$Voice)
$ErrorActionPreference='Stop'
$Package=(Resolve-Path -LiteralPath $Package).Path
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class FlowMouse {
 [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr w,int msg,IntPtr wp,IntPtr lp);
 [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr w);
}
"@
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class FlowPreview {
 [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr w, out RECT r);
 [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr w, IntPtr dc, int flags);
 [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr w,int msg,IntPtr wp,IntPtr lp);
 [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr w);
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
 [StructLayout(LayoutKind.Sequential)] public struct RECT {public int left,top,right,bottom;}
}
"@
function Save-PreviewFrame([string]$Name) {
    if (!$Screenshots){return}
    Start-Sleep -Milliseconds 215
    if ($child.HasExited) {throw "UI exited early. $($child.ExitCode)"}
    $rc=[FlowPreview+RECT]::new()
    if (![FlowPreview]::GetClientRect($hw,[ref]$rc)){throw 'Window unavailable'}
    $bmp=[Drawing.Bitmap]::new($rc.right,$rc.bottom)
    $g=[Drawing.Graphics]::FromImage($bmp)
    $dc=$g.GetHdc()
    try {if (![FlowPreview]::PrintWindow($hw,$dc,3)){throw 'PrintWindow failed'}}
    finally {$g.ReleaseHdc($dc);$g.Dispose()}
    try {$bmp.Save("$Screenshots\$Name.png",[Drawing.Imaging.ImageFormat]::Png)}
    finally {$bmp.Dispose()}
}

function Send-Pointer([int]$msg,[int]$x,[int]$y,[int]$button) {
    $point=[int]($x*$dpi)+65536*[int]($y*$dpi)
    if(![FlowMouse]::PostMessage($hw,$msg,$button,$point)){throw 'Window message failed'}
    Start-Sleep -Milliseconds 75
}
function Invoke-Tap([int]$x,[int]$y) {
    Send-Pointer 0x200 $x $y 0
    Send-Pointer 0x201 $x $y 1
    Send-Pointer 0x202 $x $y 0
    Start-Sleep -Milliseconds 100
}
function Read-Event([string]$expected) {
    $line=$child.StandardOutput.ReadLineAsync().WaitAsync([timespan]::FromSeconds(4)).GetAwaiter().GetResult()
    if(!$line){throw "No response for $expected"}
    $message=$line | ConvertFrom-Json -Depth 32
    if($Patches -and $expected -eq 'state'){
        if($message.base -ne $script:revision){throw "Stale revision $($message.base)"}
        $script:revision++
        if($message.cmd -eq 'patch'){
            if($message.state -or !$message.edits){throw 'Unexpected patch structure'}
            foreach($edit in $message.edits){
                $r=$script:current.speakers | Where-Object id -eq $edit[0]
                if($edit[1]){$r=$r.sends.($edit[1])}
                if($edit[2] -eq 'band'){$r.bands[$edit[3][0]]=$edit[3][1]}
                else{$r | Add-Member -NotePropertyName $edit[2] -NotePropertyValue $edit[3] -Force}
            }
            Write-Frame @{ack=$message.seq;revision=$script:revision}
            $script:patchCount++
            return $script:current
        }
        $script:current=$message.state
    }
    if($message.cmd -ne $expected){throw "Expected $expected, got $($message.cmd)"}
    if($expected -eq 'display'){return $message}
    $message.state
}
function Write-Frame($message) {
    $child.StandardInput.WriteLine(($message|ConvertTo-Json -Compress -Depth 32))
    $child.StandardInput.Flush()
}
$start=[Diagnostics.ProcessStartInfo]::new("$Package\UI\FlowUI.exe","--host")
$start.WorkingDirectory=$Package
$start.UseShellExecute=$false
$start.CreateNoWindow=$true
$start.RedirectStandardInput=$start.RedirectStandardOutput=$true
$start.StandardInputEncoding=$start.StandardOutputEncoding=[Text.UTF8Encoding]::new($false)
$child=[Diagnostics.Process]::Start($start)
try {
    $null=Read-Event 'ready'
    $state=@{
        closeToTray=$true;fastStart=$true;listen="personal";monitor="smart";fallback="smart";priority=@()
        assignedAt=@{};ruleEdits=@{};rules=@();schema=4
        speakers=@(foreach($id in 'game','chat','media','browser','aux1','aux2','mic1','mic2'){
            @{id=$id;enabled=($id -in 'game','chat','media','browser');volume=100;mute=$false;fx=$false;eq=$false;bands=@(foreach($hz in 32,64,125,250,500,1000,2000,4000,8000,16000){@{freq=$hz;gain=0;q=1.15}});device="";sends=@{personal=@{volume=100;mute=$false}}}
        })
        mixes=@(foreach($id in 'personal','stream','aux1','aux2','aux3'){@{id=$id;enabled=($id -in 'personal','stream')}})
    }
    if($Voice){
        $state.speakers[6].enabled=$true
        $state.speakers[6].device='fake-input'
        $state.speakers[6].deviceName='USB Test Microphone'
        $state.speakers[6].denoiseMode='performance'
        $state.speakers[6].strength=75
        $state.speakers[6].threshold=-36
        $state.speakers[6].ai=$false
    }
    $script:current=$state | ConvertTo-Json -Depth 32 | ConvertFrom-Json -Depth 32
    $script:revision=0
    $script:patchCount=0
    Write-Frame @{state=$state;preview=$true;patchVersion=[int]$Patches.IsPresent;telemetryVersion=[int]$Display.IsPresent;revision=0}
    Write-Frame @{scan=@{devices=@(@{id="usb";name="USB Headphones";input=$false;virtual=$false;default=$true},@{id="hdmi";name="HDMI";input=$false;virtual=$false;default=$false});apps=@(@{name="sample.exe";label="抖音";playing=$true;source="fallback";target="smart"});ports=@(@{key="mix:personal";id="mic";enabled=$true;busy=$false;error=""})}}
    Start-Sleep -Milliseconds 600
    $child.Refresh()
    $hw=$child.MainWindowHandle
    if(!$hw){throw 'Missing window'}
    $dpi=[FlowMouse]::GetDpiForWindow($hw)/96
    if($Voice){
        Invoke-Tap 33 92
        Save-PreviewFrame 'app-eq'
        Invoke-Tap 515 104
        Save-PreviewFrame 'voice-modes'
        foreach($x in 555,485){
            Send-Pointer 0x200 $x 588 0
            Start-Sleep -Milliseconds 520
            Save-PreviewFrame "mode-$x"
            Invoke-Tap $x 588
            $new=Read-Event state
            $mode=@{485='performance';555='quality'}[$x]
            if($new.speakers[6].denoiseMode -ne $mode -or $new.speakers[6].ai){throw "voice mode $mode"}
        }
        Invoke-Tap 142 588
        $new=Read-Event state
        if(!$new.speakers[6].ai){throw 'AI switch'}
        'OK independent voice modes'
        return
    }
    if($Display){
        function Assert-Display([bool]$visible,[bool]$peaks){
            $event=Read-Event display
            if($event.visible -ne $visible -or $event.peaks -ne $peaks){throw "Display flags $($event|ConvertTo-Json -Compress)"}
        }
        Assert-Display $true $true
        Write-Frame @{peaks=@(0.9,0.1)+(0.0,0.0)*7}
        Invoke-Tap 33 92
        Assert-Display $true $false
        Invoke-Tap 33 43
        Assert-Display $true $true
        [void][FlowMouse]::PostMessage($hw,0x112,0xf020,0)
        Assert-Display $false $false
        [void][FlowMouse]::PostMessage($hw,0x112,0xf120,0)
        Assert-Display $true $true
        'OK subscriptions mix/effects/minimize/restore'
        return
    }
    Invoke-Tap 190 245
    $new=Read-Event state
    if ($new.speakers[0].volume -notin (15..24)) {throw 'Game fader'}
    'OK fader'
    Invoke-Tap 953 216
    $new=Read-Event state
    if ($new.speakers[0].sends.stream.volume -ne 100) {throw 'Missing send'}
    'OK crosspoint'
    Invoke-Tap 753 263
    $new=Read-Event state
    if (!$new.speakers[0].sends.personal.expanded){throw 'Expand stereo'}
    Invoke-Tap 555 196
    $new=Read-Event state
    if ($new.speakers[0].sends.personal.left -notin (18..27)){throw 'Left fader'}
    Invoke-Tap 640 260
    $new=Read-Event state
    if ($new.speakers[0].sends.personal.right -notin (69..79)){throw 'Right fader'}
    Invoke-Tap 601 228
    $new=Read-Event state
    $send=$new.speakers[0].sends.personal
    if ($send.volume -notin (45..55) -or $new.speakers[0].sends.stream.volume -ne 100){throw 'Independent master'}
    Write-Frame @{peaks=@(0.32,0.04,0.9,0.55,0.01,0.1,0.035,0.04,0,0,0,0,0,0,0,0)}
    Save-PreviewFrame 'stereo'
    Write-Frame @{peaks=@(0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)}
    Invoke-Tap 753 263
    $new=Read-Event state
    $collapsed=$new.speakers[0].sends.personal
    if ($collapsed.expanded -or $collapsed.left -ne $send.left -or $collapsed.right -ne $send.right){throw 'Collapse stereo'}
    Save-PreviewFrame 'collapsed'
    Invoke-Tap 494 226
    $new=Read-Event state
    if (!$new.speakers[0].sends.personal.mute){throw 'Mute send'}
    Save-PreviewFrame 'mute-send'
    Invoke-Tap 494 226
    $new=Read-Event state
    if ($new.speakers[0].sends.personal.mute){throw 'Unmute send'}
    Invoke-Tap 1076 194
    $new=Read-Event state
    if ($new.speakers[0].sends.stream){throw 'Disconnect at top right'}
    Save-PreviewFrame 'disconnect-send'
    'OK L/R controls, independent master, collapse and disconnect'
    Invoke-Tap 1072 124
    $new=Read-Event state
    if ($new.listen -ne "stream"){throw 'Stream listen'}
    'OK monitoring'
    Invoke-Tap 421 254
    $new=Read-Event state
    if (!$new.speakers[0].fx){throw 'Bypass'}
    'OK effect switch'
    Invoke-Tap 245 123
    Save-PreviewFrame 'chip-click'
    # A plain click must leave the chip available for the following drag.
    Send-Pointer 0x200 245 123 0
    Send-Pointer 0x201 245 123 1
    foreach($y in 139,170,211,260,310,343){ Send-Pointer 0x200 229 $y 1 }
    Send-Pointer 0x202 229 343 0
    $new=Read-Event state
    if ($new.ruleEdits.'sample.exe' -ne 'chat'){throw 'Incorrect drag destination'}
    'OK drag to Chat'
    Save-PreviewFrame 'chip'
    Invoke-Tap 419 326
    $null=Read-Event inventory
    Invoke-Tap 825 276
    Save-PreviewFrame 'channel'
    Invoke-Tap 826 352
    $new=Read-Event state
    if($new.ruleEdits.'sample.exe' -ne 'game'){throw 'channel selector'}
    'OK channel reassignment'
    Invoke-Tap 94 54
    Invoke-Tap 423 123
    $null=Read-Event inventory
    Invoke-Tap 791 177
    Save-PreviewFrame 'direct'
    Invoke-Tap 807 285
    $new=Read-Event state
    if($new.fallback -ne 'physical:usb'){throw ('direct device ' + $new.fallback)}
    'OK direct physical output'
    Invoke-Tap 791 177
    Invoke-Tap 807 219
    $new=Read-Event state
    if($new.fallback -ne 'monitor'){throw 'direct monitor'}
    'OK direct follows monitoring'
    Invoke-Tap 94 54
    Invoke-Tap 1015 44
    Invoke-Tap 1140 96
    Send-Pointer 0x200 370 312 0
    Send-Pointer 0x201 370 312 1
    foreach($y in 320,330,344,358,374){ Send-Pointer 0x200 370 $y 1 }
    Save-PreviewFrame 'drag'
    Send-Pointer 0x202 370 374 0
    $new=Read-Event state
    if($new.priority[0] -ne 'hdmi'){throw 'sort priority'}
    'OK drag priority'
    Invoke-Tap 94 54
    Invoke-Tap 33 92
    Invoke-Tap 200 179
    Invoke-Tap 140 179
    $new=Read-Event state
    if (!$new.speakers[0].eq){throw 'EQ toggle'}
    'OK EQ control'
    Save-PreviewFrame 'eq-eight'
    Invoke-Tap 778 179
    Invoke-Tap 735 419
    $new=Read-Event state
    if($new.speakers[0].stars.Count -ne 8 -or $new.speakers[0].stars[7].name -ne '预设 8'){throw 'Save eighth EQ preset'}
    Save-PreviewFrame 'eq-saved'
    Send-Pointer 0x200 778 179 0
    Send-Pointer 0x204 778 179 2
    Send-Pointer 0x205 778 179 0
    Invoke-Tap 798 254
    $new=Read-Event state
    if ($null -ne $new.speakers[0].stars[7]){throw 'Remove eighth EQ preset'}
    'OK save and remove eighth EQ preset'
    Invoke-Tap 33 690
    Save-PreviewFrame 'about'
    Invoke-Tap 600 520
    Invoke-Tap 33 740
    foreach($enabled in $true,$false){
        Invoke-Tap 1127 638
        $event=$child.StandardOutput.ReadLineAsync().WaitAsync([timespan]::FromSeconds(4)).GetAwaiter().GetResult() | ConvertFrom-Json
        if($event.cmd -ne 'autoStart' -or $event.enabled -ne $enabled){throw 'Unexpected startup command'}
        Write-Frame @{autoStart=$enabled}
        Start-Sleep -Milliseconds 170
        Save-PreviewFrame "startup-$enabled"
    }
    'OK startup switch'
    Invoke-Tap 960 218
    Invoke-Tap 925 328
    $new=Read-Event state
    if ($new.windowsOutput -ne 'usb'){throw ('Output selection ' + $new.windowsOutput)}
    'OK physical output'
    Invoke-Tap 960 218
    Invoke-Tap 925 328
    $retry=Read-Event state
    if ($retry.defaultRevision -le $new.defaultRevision){throw 'Same-device request missing'}
    'OK reapply output'
    Invoke-Tap 960 218
    Save-PreviewFrame 'windows'
    Invoke-Tap 925 260
    $new=Read-Event state
    if($new.windowsOutput -ne 'monitor'){throw 'follow monitor'}
    'OK Windows follows monitoring'
    Invoke-Tap 947 286
    Invoke-Tap 936 329
    $new=Read-Event state
    if ($new.windowsInput -ne 'mix:personal'){throw ('Input selection ' + $new.windowsInput)}
    'OK virtual input'
    Invoke-Tap 358 106
    foreach($option in @(@(252,'low'),@(355,'balanced'),@(450,'stable'))){
        Invoke-Tap $option[0] 166
        $new=Read-Event state
        if ($new.buffers.profile -ne $option[1]){throw "Buffer profile $option"}
    }
    Send-Pointer 0x200 720 167 0
    Save-PreviewFrame 'buffers'
    $bufferKeys='app','capture','mic','monitor','recording','playback'
    for ($row=0;$row -lt 6;$row++) {
        $key=$bufferKeys[$row]
        $y=231 + 66*$row
        Invoke-Tap 1092 $y
        $new=Read-Event state
        if ($new.buffers.$key.auto -ne $false){throw "Toggle manual $key"}
        Invoke-Tap 975 $y
        if ($row -eq 0){ Save-PreviewFrame 'queue-menu' }
        Invoke-Tap 975 ($y+109)
        $new=Read-Event state
        $expected=if ($row -eq 5){15}else{30}
        if ($new.buffers.$key.ms -ne $expected){throw "Manual $key (got $($new.buffers.$key.ms) ms)"}
        Invoke-Tap 1092 $y
        $new=Read-Event state
        if (!$new.buffers.$key.auto -or $new.buffers.$key.ms -ne $expected){throw "Remember manual $key"}
        "OK $key automatic and manual"
    }
    Invoke-Tap 1110 166
    $new=Read-Event state
    if ($new.buffers.PSObject.Properties.Name){throw 'Reset buffer defaults'}
    'OK restore buffer defaults'
    Save-PreviewFrame 'buffer-defaults'
    Invoke-Tap 259 105
    Save-PreviewFrame 'system-note'
    Write-Frame @{show=$true}
    Start-Sleep -Milliseconds 160
    [void]$child.CloseMainWindow()
    $null=Read-Event close
    if(!$child.WaitForExit(3000) -or $child.ExitCode -ne 0){throw 'Close failed'}
    if($Patches -and $script:patchCount -lt 5){throw 'Missing parameter patches'}
    'OK close'
} finally {
    if (!$child.HasExited) {
        Write-Frame @{quit=$true}
        $child.StandardInput.Dispose()
        [void]$child.WaitForExit(2000)
    }
    $child.Dispose()
}
