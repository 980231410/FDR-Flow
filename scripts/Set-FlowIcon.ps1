# Attach the same multi-resolution icon to the packaged Rust executable.
param([Parameter(Mandatory)][string]$Exe,[Parameter(Mandatory)][string]$Icon)
$ErrorActionPreference='Stop'
if(!('FlowIconResource' -as [type])){
Add-Type @"
using System;
using System.IO;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class FlowIconResource {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr BeginUpdateResource(string file,bool discard);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool UpdateResource(IntPtr h,IntPtr type,IntPtr id,ushort lang,byte[] data,int size);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool EndUpdateResource(IntPtr h,bool discard);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr LoadLibraryEx(string file,IntPtr reserved,uint flags);
    [DllImport("kernel32.dll")] static extern IntPtr FindResource(IntPtr h,IntPtr name,IntPtr type);
    [DllImport("kernel32.dll")] static extern IntPtr LoadResource(IntPtr h,IntPtr r);
    [DllImport("kernel32.dll")] static extern IntPtr LockResource(IntPtr r);
    [DllImport("kernel32.dll")] static extern int SizeofResource(IntPtr h,IntPtr r);
    [DllImport("kernel32.dll")] static extern bool FreeLibrary(IntPtr h);
    public static void Embed(string exe,string ico,string version){
        byte[] source=File.ReadAllBytes(ico);
        int count=BitConverter.ToUInt16(source,4);
        byte[] group=new byte[6+14*count];
        Array.Copy(source,group,6);
        IntPtr h=BeginUpdateResource(exe,false);
        if(h==IntPtr.Zero)throw new Win32Exception();
        bool discard=true;
        try{
            for(int i=0;i<count;i++){
                int offset=6+16*i;
                byte[] data=new byte[BitConverter.ToInt32(source,offset+8)];
                Array.Copy(source,BitConverter.ToInt32(source,offset+12),data,0,data.Length);
                Array.Copy(source,offset,group,6+14*i,12);
                Array.Copy(BitConverter.GetBytes((ushort)(i+1)),0,group,18+14*i,2);
                if(!UpdateResource(h,(IntPtr)3,(IntPtr)(i+1),0,data,data.Length))throw new Win32Exception();
            }
            if(!UpdateResource(h,(IntPtr)14,(IntPtr)1,0,group,group.Length))throw new Win32Exception();
            var m=LoadLibraryEx(version,IntPtr.Zero,2);
            if(m==IntPtr.Zero)throw new Win32Exception();
            try {
                var r=FindResource(m,(IntPtr)1,(IntPtr)16);
                if(r==IntPtr.Zero)throw new Win32Exception();
                var data=new byte[SizeofResource(m,r)];
                var p=LockResource(LoadResource(m,r));
                if(p==IntPtr.Zero)throw new Win32Exception();
                Marshal.Copy(p,data,0,data.Length);
                if(!UpdateResource(h,(IntPtr)16,(IntPtr)1,0,data,data.Length))throw new Win32Exception();
            }finally{FreeLibrary(m);}
            discard=false;
        }finally{
            if(!EndUpdateResource(h,discard))throw new Win32Exception();
        }
    }
}
"@
}
. "$PSScriptRoot/Version.ps1"
$dir=(New-Item -ItemType Directory -Force "$FlowRoot/.work").FullName
$title=[IO.Path]::GetFileNameWithoutExtension($Exe)
$attrs=New-FlowAttributes $dir (Get-FlowVersion) $title
& "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:library "/out:$dir\$title.version.dll" $attrs
if($LASTEXITCODE){throw 'UI version resource failed'}
[FlowIconResource]::Embed((Resolve-Path -LiteralPath $Exe).Path,(Resolve-Path -LiteralPath $Icon).Path,"$dir\$title.version.dll")
