using FDMixer;
using System.Text.Json;

internal static class JournalCheck
{
    public static void Run(Action<bool,string> check)
    {
        string dir=Directory.CreateTempSubdirectory("Flow-Journal-").FullName;
        try{
            string path=Path.Combine(dir,"error.log");
            string journal=Path.Combine(dir,"routes.json");
            File.WriteAllText(journal,"keep");
            var log=new EventJournal(dir,"error");
            for(int i=0;i<10000;i++)log.Write("attach","failed","attempt "+i,"game",5);
            log.Write("attach","failed","second","chat",5);
            log.Write("attach","recovered",device:"game");
            check(log.Complete().Wait(3000),"log flush deadline");
            var events=File.ReadLines(path).Select(x=>JsonSerializer.Deserialize<JsonElement>(x)).ToArray();
            check(events.Length==4&&events[0].GetProperty("detail").GetString()=="attempt 0"&&
                events[2].GetProperty("count").GetInt32()==10000&&events[2].GetProperty("detail").GetString()=="attempt 9999"&&
                events[3].GetProperty("result").GetString()=="recovered","journal first/last, separate endpoints and recovery");
            var rotate=new EventJournal(dir,"error",2048);
            for(int i=0;i<120;i++)rotate.Write("rotate","done",i.ToString());
            check(rotate.Complete().Wait(3000)&&Directory.GetFiles(dir,"error.log*").Length==3&&
                Directory.GetFiles(dir,"error.log*").All(f=>new FileInfo(f).Length<=2048)&&File.ReadAllText(journal)=="keep","bounded rotation preserves route recovery");
            using(var held=File.Open(path,FileMode.Open,FileAccess.ReadWrite,FileShare.None)){
                var locked=new EventJournal(dir,"error");
                for(int i=0;i<100;i++)locked.Write("busy","trace");
                check(locked.Complete().Wait(1500)&&locked.Failures==1,"locked journal backs off");
            }
            var bad=new EventJournal(journal,"setup-devices");
            bad.Write("setup","failed");
            check(bad.Complete().Wait(1500)&&bad.Failures==1,"unwritable journal cannot stop cleanup");
            File.AppendAllText(path,"partial");
            var restart=new EventJournal(dir,"error");
            restart.Write("restart","ready");
            check(restart.Complete().Wait(1500)&&File.ReadLines(path).Last().StartsWith("{")&&File.ReadLines(path).Last().Contains("restart"),"recover interrupted log");
        }finally{Directory.Delete(dir,true);}
    }
}
