using Microsoft.Win32;

namespace FDMixer;

internal static class LoginStartup
{
    const string Key=@"Software\Microsoft\Windows\CurrentVersion\Run";
    const string Name="FDR Flow";
    static string Legacy=>"\""+Path.Combine(AppFiles.Root,"FDR Flow.exe")+"\"";

    static string Command=>Legacy+" --tray";
    static bool IsLegacy(RegistryKey? run) =>
        string.Equals(run?.GetValue(Name) as string,Legacy,StringComparison.OrdinalIgnoreCase);
    static bool Owns(RegistryKey? run) => IsLegacy(run) ||
        string.Equals(run?.GetValue(Name) as string,Command,StringComparison.OrdinalIgnoreCase);

    public static void Migrate()
    {
        try
        {
            using var read=Registry.CurrentUser.OpenSubKey(Key);
            if(!IsLegacy(read)||Command.Length>260)return;
            using var run=Registry.CurrentUser.OpenSubKey(Key,true);
            if(IsLegacy(run))run!.SetValue(Name,Command,RegistryValueKind.String);
        }
        catch(Exception e) when(e is UnauthorizedAccessException or IOException or System.Security.SecurityException)
        {
            System.Diagnostics.Trace.WriteLine(e.Message);
        }
    }

    public static bool Enabled()
    {
        try
        {
            using var run=Registry.CurrentUser.OpenSubKey(Key);
            return Owns(run);
        }
        catch(Exception e) when(e is UnauthorizedAccessException or IOException or System.Security.SecurityException)
        {
            return false;
        }
    }

    public static void Set(bool enabled)
    {
        try
        {
            if(enabled && Command.Length>260)
                throw new IOException("程序路径太长，请将 FDR Flow 移到较短的路径。");
            using var run=enabled ? Registry.CurrentUser.CreateSubKey(Key) : Registry.CurrentUser.OpenSubKey(Key,true);
            if(enabled)run!.SetValue(Name,Command,RegistryValueKind.String);
            else if(Owns(run))run!.DeleteValue(Name,false);
            if(Owns(run)!=enabled)throw new IOException("启动项写入后校验失败。");
        }
        catch(Exception e) when(e is UnauthorizedAccessException or IOException or System.Security.SecurityException)
        {
            throw new IOException("无法更改开机自启动设置。"+e.Message,e);
        }
    }
}
