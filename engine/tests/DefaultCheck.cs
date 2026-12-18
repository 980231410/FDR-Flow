using NAudio.CoreAudioApi;
using FDMixer;

// Hardware integration test. No application sessions other than PID 0 are routed.
internal static class DefaultCheck
{
    public static void Run()
    {
        using var e=new MMDeviceEnumerator();
        var render=AudioPolicy.Defaults(e,DataFlow.Render);
        var capture=AudioPolicy.Defaults(e,DataFlow.Capture);
        var devices=Snapshot.Scan().Devices.Where(d=>!d.Virtual).ToArray();
        var speakers=devices.Where(d=>!d.Input).OrderBy(d=>d.Default).ToArray();
        var mics=devices.Where(d=>d.Input).OrderBy(d=>d.Default).ToArray();
        if(speakers.Length==0||mics.Length==0)throw new Exception("Need real devices");
        Console.WriteLine($"Physical choices: {speakers.Length} outputs, {mics.Length} inputs");
        string input=mics[0].Id,output=speakers[0].Id;
        bool Equal(DataFlow f,Dictionary<Role,string> expected)=>expected.SequenceEqual(AudioPolicy.Defaults(e,f));
        bool At(DataFlow f,string id)
        {
            var d=AudioPolicy.Defaults(e,f);
            return d.GetValueOrDefault(Role.Console)==id&&d.GetValueOrDefault(Role.Multimedia)==id;
        }
        void Expect(Func<bool> condition,string text)
        {
            if(!SpinWait.SpinUntil(condition,7000))throw new Exception(text);
            Console.WriteLine("pass · "+text);
        }
        void RestoreIfNeeded(DataFlow f,Dictionary<Role,string> baseline)
        {
            var current=AudioPolicy.Defaults(e,f);
            foreach(var (role,id) in baseline)
                if(current.TryGetValue(role,out var actual)&&actual!=id&&
                   (actual==input||actual==output||actual==render[Role.Multimedia]||actual==capture[Role.Multimedia]||
                    Snapshot.Scan().Devices.Any(d=>d.Id==actual&&d.Name.Contains("FD Mixer "))))
                    AudioPolicy.SetDefault(id,role);
        }
        MixerState Set(string play="",string record="")=>new(){Listen="off",Monitor=render[Role.Multimedia],
            Priority=[output],WindowsInput=record,WindowsOutput=play};
        try
        {
            using(var engine=new Engine(Set(),onlyPid:0))
            {
                Expect(()=>engine.Endpoints.Count(p=>p.Id!=""&&!p.Busy)==13,"all endpoints ready");
                Expect(()=>Equal(DataFlow.Render,render)&&Equal(DataFlow.Capture,capture),"no initial Windows change");
                string personal=engine.Endpoints.Single(x=>x.Key=="mix:personal").Id;
                string stream=engine.Endpoints.Single(x=>x.Key=="mix:stream").Id;
                engine.Update(Set("smart","mix:personal"));
                Expect(()=>At(DataFlow.Render,output)&&At(DataFlow.Capture,personal),"smart physical output and Personal recording");
                Thread.Sleep(2900);
                if(!At(DataFlow.Capture,personal))throw new Exception("host guard overwrote Personal");
                Expect(()=>AudioPolicy.Defaults(e,DataFlow.Render)[Role.Communications]==render[Role.Communications]&&
                    AudioPolicy.Defaults(e,DataFlow.Capture)[Role.Communications]==capture[Role.Communications],"communications roles retained");
                var changed=Set("smart","mix:stream");
                changed.Priority=[render[Role.Multimedia],output];
                engine.Update(changed);
                Expect(()=>At(DataFlow.Render,render[Role.Multimedia])&&At(DataFlow.Capture,stream),"reorder Smart Switch and switch to Stream");
                var off=Set();
                off.Mixes[1].Enabled=false;
                engine.Update(off);
                Expect(()=>engine.Endpoints.Any(x=>x.Key=="mix:stream"&&!x.Enabled)&&Equal(DataFlow.Render,render)&&Equal(DataFlow.Capture,capture),"disabled selected mix restores original input");
                engine.Update(Set(output,input));
                Expect(()=>At(DataFlow.Capture,input)&&At(DataFlow.Render,output),"explicit physical devices");
                engine.Update(Set());
                Expect(()=>Equal(DataFlow.Render,render)&&Equal(DataFlow.Capture,capture),"clear both selections");
                engine.Update(Set(output,"mix:personal"));
                Expect(()=>At(DataFlow.Capture,personal)&&At(DataFlow.Render,output),"reselect before exit");
            }
            Expect(()=>Equal(DataFlow.Render,render)&&Equal(DataFlow.Capture,capture),"exit restores all roles");
            if(speakers.Length>1)
            {
                using(var engine=new Engine(Set(render[Role.Multimedia],"mix:stream"),onlyPid:0))
                {
                    Expect(()=>engine.Endpoints.Any(x=>x.Key=="mix:stream"&&x.Enabled&&At(DataFlow.Capture,x.Id)),
                        "remembered virtual input applied on launch");
                    AudioPolicy.SetDefault(output,Role.Console);
                    AudioPolicy.SetDefault(output,Role.Multimedia);
                    Thread.Sleep(1300);
                    if(!At(DataFlow.Render,output))throw new Exception("External output change overwritten");
                    AudioPolicy.SetDefault(input,Role.Console);
                    AudioPolicy.SetDefault(input,Role.Multimedia);
                    Thread.Sleep(1100);
                    if(!At(DataFlow.Capture,input))throw new Exception("External input change overwritten");
                }
                Expect(()=>At(DataFlow.Render,output)&&At(DataFlow.Capture,input),"external changes retained through exit");
                RestoreIfNeeded(DataFlow.Capture,capture);
                RestoreIfNeeded(DataFlow.Render,render);
            }
            if(mics.Length>1)
            {
                using(var engine=new Engine(Set("","mix:stream"),onlyPid:0))
                {
                    Expect(()=>engine.Endpoints.Any(x=>x.Key=="mix:stream"&&x.Enabled&&At(DataFlow.Capture,x.Id)),"remembered virtual input applied on launch");
                    AudioPolicy.SetDefault(input,Role.Multimedia);
                    Thread.Sleep(1200);
                }
                Expect(()=>AudioPolicy.Defaults(e,DataFlow.Capture)[Role.Multimedia]==input,"external change preserved on exit");
            }
        }
        finally
        {
            RestoreIfNeeded(DataFlow.Capture,capture);
            RestoreIfNeeded(DataFlow.Render,render);
            if(!Equal(DataFlow.Render,render)||!Equal(DataFlow.Capture,capture))throw new Exception("Default restoration mismatch");
            Console.WriteLine("pass · test cleanup verified");
        }
    }
}
