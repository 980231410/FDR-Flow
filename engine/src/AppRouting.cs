using System.IO.Enumeration;
using System.Text;
using System.Text.Json;
using System.Security.Cryptography;
using System.Collections.Concurrent;

namespace FDMixer;

public record AppIdentity(string Label,string Category);
public record Assignment(string Target,string Source);
public record AppCard(string Name,string Label,string Target,string Source,bool Playing,bool Mismatch=false,string Exe="",string Prediction="");

public static class AppRouting
{
    static readonly Dictionary<string,AppIdentity> Known=new(StringComparer.OrdinalIgnoreCase);
    static readonly ConcurrentDictionary<string,AppIdentity> Others=new(StringComparer.OrdinalIgnoreCase);
    static readonly HashSet<Guid> Games=[];
    public static int AppNames=>Known.Count;
    public static int GameNames=>Games.Count;
    static AppRouting()
    {
        using var data=File.OpenRead(Path.Combine(AppFiles.Root,"Rules","apps.json"));
        var catalog=JsonSerializer.Deserialize<Dictionary<string,Dictionary<string,string>>>(data)!;
        foreach(var (target,items) in catalog)
            foreach(var (display,aliases) in items)
                foreach(var name in aliases.Split('|')) Known.Add(name+".exe",new(display,target));
        using var hashes=File.OpenRead(Path.Combine(AppFiles.Root,"Rules","games.bin"));
        Span<byte> fingerprint=stackalloc byte[16];
        while(hashes.Position<hashes.Length)
        {
            hashes.ReadExactly(fingerprint);
            Games.Add(new(fingerprint));
        }
    }

    internal static AppIdentity Predict(string exe,string? path)
    {
        var known=Identify(exe);
        if(string.IsNullOrEmpty(path)||known.Category!="")return known;
        if(exe.Equals("browser.exe",StringComparison.OrdinalIgnoreCase)&&path.Contains("Yandex",StringComparison.OrdinalIgnoreCase))
            return new("Yandex","browser");
        if(exe.Equals("javaw.exe",StringComparison.OrdinalIgnoreCase)&&path.Contains("minecraft",StringComparison.OrdinalIgnoreCase))
            return new("Minecraft","game");
        if(path.Contains(@"\steamapps\common\",StringComparison.OrdinalIgnoreCase)&&!path.Contains("wallpaper_engine",StringComparison.OrdinalIgnoreCase))
            return known with {Category="game"};
        return known;
    }
    public static AppIdentity Identify(string exe)
    {
        if(Known.TryGetValue(exe,out var item))return item;
        return Others.GetOrAdd(exe,static name=>{
            string lower=name.ToLowerInvariant();
            var hash=SHA256.HashData(Encoding.UTF8.GetBytes(lower));
            bool game=Games.Contains(new Guid(hash.AsSpan(0,16))) ||
                lower.EndsWith("-win64-shipping.exe") || lower.EndsWith("-win32-shipping.exe");
            return new(Path.GetFileNameWithoutExtension(name),game?"game":"");
        });
    }

    // Only the built-in monitoring tools can legitimately keep a second playback session.
    // A manual change of output must neither add nor remove this exception.
    internal static bool IsMonitoringApp(string exe)=>Known.TryGetValue(exe,out var app)&&app.Category=="smart";

    // Both the badges and the audio graph use this exact same precedence.
    public static Assignment Route(this MixerState s,string exe,string device="",string hint="",string? key=null,bool predict=false)
    {
        bool Usable(string? id)=>id=="smart"||s.Speakers.Any(x=>x.Id==id && x.Active && !x.Mic);
        var fallback=s.Fallback is "smart" or "monitor" || s.Fallback.StartsWith("physical:",StringComparison.Ordinal) ? s.Fallback : "smart";
        if(!predict&&(s.RuleEdits.TryGetValue(key??exe.ToLowerInvariant(),out var manual)||s.RuleEdits.TryGetValue(exe.ToLowerInvariant(),out manual)))
            return Usable(manual)?new(manual,"manual"):new(fallback,"fallback");
        foreach(var rule in s.Rules)
            if(Usable(rule.Target)&&FileSystemName.MatchesSimpleExpression(rule.Pattern,exe,true))return new(rule.Target,"rule");
        var target=hint!=""?hint:Identify(exe).Category;
        return Usable(target)?new(target,"builtin"):new(fallback,"fallback");
    }
}

// The five-second grace period only affects the UI, never the lifetime of an audio port.
internal sealed class PlaybackHistory
{
    readonly Dictionary<string,(Session App,long Last)> recent=new(StringComparer.OrdinalIgnoreCase);
    public void Observe(Session app,long now)
    {
        var key=app.RuleKey;
        if(!recent.TryGetValue(key,out var old)||old.Last<=now)recent[key]=(app,now);
    }
    public void Expire(long now)
    {
        foreach(var (key,entry) in recent)
            if(now-entry.Last>=5000)recent.Remove(key);
    }
    public AppCard[] Visible(MixerState state,long now,PlaybackPolicy? policy=null)
    {
        List<AppCard> result=[];
        foreach(var (key,entry) in recent)
        {
            long elapsed=now-entry.Last;
            if(elapsed>=5000){recent.Remove(key);continue;}
            var app=entry.App;
            var route=state.Route(app.Name,app.Device,app.Hint,key);
            result.Add(new(key,app.Label??AppRouting.Identify(app.Name).Label,route.Target,route.Source,elapsed<250,policy?.Mismatch(key)==true,app.Name,state.Route(app.Name,hint:app.Hint,predict:true).Target));
        }
        return result.ToArray();
    }
}
