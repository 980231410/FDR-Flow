namespace FDMixer;
internal static class AppFiles
{
    public static readonly string Root=new DirectoryInfo(AppContext.BaseDirectory).Name.Equals("Runtime",StringComparison.OrdinalIgnoreCase)
        ?Path.GetFullPath(Path.Combine(AppContext.BaseDirectory,"..")):AppContext.BaseDirectory;
}
