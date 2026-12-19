using Microsoft.Win32;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Xml.Linq;
namespace FDMixer;

internal record AppInfo(string Name,string Label,string Exe,string Hint,string Prediction="");
internal static class AppInventory
{
    public static AppInfo Entry(string path,string? title=null,string? appId=null)
    {
        var name=Path.GetFileName(path).ToLowerInvariant();
        var identity=AppRouting.Predict(name,path);
        var fallback=identity.Label;
        if(title==null && File.Exists(path))
            try { title=FileVersionInfo.GetVersionInfo(path).ProductName; }catch{ }
        return new(Session.Key(name,path,appId),string.IsNullOrWhiteSpace(title)||title.Length>80?fallback:title.Trim(),name,identity.Category);
    }
    public static AppInfo[] Scan()
    {
        Dictionary<string,AppInfo> apps=new(StringComparer.OrdinalIgnoreCase);
        void Add(string? path,string? title=null,string? appId=null)
        {
            if(string.IsNullOrWhiteSpace(path))return;
            path=Environment.ExpandEnvironmentVariables(path).Trim().Trim('"');
            if(!path.EndsWith(".exe",StringComparison.OrdinalIgnoreCase)||!File.Exists(path))return;
            var name=Path.GetFileName(path).ToLowerInvariant();
            if(name.StartsWith("unins")||name is "fd mixer.exe" or "fdr flow.exe" or "flowui.exe" or "setup.exe" or "update.exe" or "uninstall.exe" or "msiexec.exe" or "explorer.exe" or "cmd.exe")return;
            var key=Session.Key(name,path,appId);
            if(!apps.ContainsKey(key))apps.Add(key,Entry(path,title,appId));
        }
        void ShellApps()
        {
            dynamic shell=Activator.CreateInstance(Type.GetTypeFromProgID("Shell.Application")!)!;
            dynamic folder=shell.NameSpace("shell:AppsFolder");
            using var root=Registry.CurrentUser.OpenSubKey(@"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages");
            string[]? packages=null;
            Dictionary<string,XDocument> manifests=new(StringComparer.OrdinalIgnoreCase);
            try{
            foreach(dynamic item in folder.Items())
            {
                try
                {
                    string label=item.Name;
                    string path=item.Path;
                    Add(path,label);
                    Add(item.ExtendedProperty("System.Link.TargetParsingPath") as string,label);
                    if(path.Contains('!'))
                    {
                        var ids=path.Split('!');
                        packages??=root?.GetSubKeyNames()??[];
                        var parts=ids[0].Split('_');
                        var package=packages.FirstOrDefault(x=>x.StartsWith(parts[0]+"_")&&x.EndsWith("_"+parts[^1]));
                        if(package==null)continue;
                        using var key=root!.OpenSubKey(package);
                        if(key?.GetValue("PackageRootFolder") is not string dir)continue;
                        if(!manifests.TryGetValue(dir,out var manifest))
                            manifests[dir]=manifest=XDocument.Load(Path.Combine(dir,"AppxManifest.xml"));
                        var app=manifest.Descendants().FirstOrDefault(x=>x.Name.LocalName=="Application"&&(string?)x.Attribute("Id")==ids[1]);
                        if(app?.Attribute("Executable") is {} file)Add(Path.Combine(dir,file.Value),label,path);
                    }
                }
                catch(Exception){ }
            }
            }finally{Marshal.FinalReleaseComObject(folder);Marshal.FinalReleaseComObject(shell);}
        }
        try{ShellApps();}catch(Exception){}
        foreach(var root in new[]{Registry.CurrentUser,Registry.LocalMachine})
        foreach(string prefix in new[]{@"Software\",@"Software\WOW6432Node\"})
        foreach(string node in new[]{"App Paths","Uninstall"})
        {
            using var parent=root.OpenSubKey(prefix+@"Microsoft\Windows\CurrentVersion\"+node);
            if(parent==null)continue;
            foreach(var name in parent.GetSubKeyNames())
            try
            {
                using var key=parent.OpenSubKey(name);
                if(node=="App Paths")Add(key?.GetValue("") as string);
                else if(key?.GetValue("DisplayIcon") is string icon)
                   Add(icon.Split(',')[0],key.GetValue("DisplayName") as string);
            }
            catch(Exception){}
        }
        foreach(var p in Process.GetProcesses())using(p)
            try{if(p.MainWindowHandle!=0)Add(p.MainModule?.FileName,null,PlaybackPolicy.Identity((uint)p.Id));}catch(Exception){}
        return apps.Values.OrderBy(x=>x.Label).ToArray();
    }
}
