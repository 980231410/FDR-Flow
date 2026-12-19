using FDMixer;

internal static class PlaybackCheck
{
    sealed class Output:IPlaybackRoutes
    {
        public string[] Roles=["",""];
        public int Reads,Writes;
        public bool RejectWrite,IgnoreWrite,RejectRead,RejectSecond;
        public string Read(uint pid,int role)
        {
            Reads++;
            if(RejectRead)throw new UnauthorizedAccessException();
            if(pid==10)throw new ArgumentException("PID has no audio identity");
            return Roles[role];
        }
        public void Write(uint pid,int role,string value)
        {
            Writes++;
            if(RejectWrite||RejectSecond&&role==1)throw new FileNotFoundException();
            if(!IgnoreWrite)Roles[role]=value;
        }
        public void Dispose(){}
    }
    public static void Run(Action<bool,string> check)
    {
        check(!WindowsPlaybackRoutes.HasPreference(unchecked((int)0x80070002))&&
              !WindowsPlaybackRoutes.HasPreference(unchecked((int)0x80070490))&&
              WindowsPlaybackRoutes.HasPreference(0),"both missing per-app role results mean system default");
        bool denied=false;
        try{WindowsPlaybackRoutes.HasPreference(unchecked((int)0x80070005));}
        catch(UnauthorizedAccessException){denied=true;}
        check(denied,"access denied is not treated as a default preference");
        var silent=new Session(10,"test.exe","old");
        var player=silent with {Pid=20,Audible=true};
        check(PlaybackPolicy.Candidates([silent,player,player]).SequenceEqual(new uint[]{20,10}),"active audio utility before silent helper");
        foreach(var id in new string?[]{null,"Package_X!App"}){
            var paused=PlaybackPolicy.PausedSession(@"C:\review\audio-test.exe",id,"");
            var expected=Session.Key("audio-test.exe",@"C:\review\audio-test.exe",id);
            var profile=new MixerState{RuleEdits={{expected,"game"}}};
            check(profile.Route(paused.Name,key:paused.RuleKey).Target=="game","paused identity "+expected);
        }
        var output=new Output();
        string old=StateStore.Folder;
        StateStore.Folder=Path.Combine(old,"fake-policy");
        try
        {
            using var policy=new PlaybackPolicy(output);
            policy.Restore([]);
            check(!policy.RouteMismatch(20,[player],"game",0)&&
                !Enumerable.Range(1,5).Any(i=>policy.CheckPending([player],400*i))&&
                policy.CheckPending([player],2400),"watch suspect even with slow device refresh");
            check(!policy.CheckPending([],2800)&&!policy.HasPendingCheck,"stale stream cancels suspicion");
            const string path=@"C:\FlowTest\test.exe";
            string? Switch(string? destination)=>policy.Switch(path,null,[10,20],destination);
            check(Switch("media")==null&&output.Writes==2&&output.Roles.All(v=>v.Contains("media")),"invalid helper PID retries known session, both roles set");
            check(Switch("media")==null&&output.Writes==2,"unchanged preference avoids repeat writes");
            check(Switch(null)==null&&output.Roles.All(v=>v=="")&&!policy.Pending,"unset roles return to default");
            output.Roles=["left","right"];
            check(Switch("game")==null&&Switch("media")==null&&Switch(null)==null&&output.Roles.SequenceEqual(new[]{"left","right"}),"retarget preserves distinct previous roles");
            output.RejectSecond=true;
            check(Switch("media")!=null&&output.Roles.SequenceEqual(new[]{"left","right"})&&!policy.Pending,
                "second role failure compensates the first role");
            output.RejectSecond=false;
            Switch("game");
            output.RejectSecond=true;
            check(Switch("media")!=null&&output.Roles.All(v=>v.Contains("game"))&&policy.Pending,
                "failed retarget preserves both previously assigned roles");
            output.RejectSecond=false;
            check(Switch(null)==null&&output.Roles.SequenceEqual(new[]{"left","right"}),"original pair survives compensation");
            output.RejectWrite=true;
            int writes=output.Writes;
            check(Switch("media")?.Contains("80070002")==true&&output.Writes==writes+1,"missing target on write is reported once");
            output.RejectWrite=false;
            check(Switch("media")==null&&Switch(null)==null&&output.Roles[0]=="left","retry preserves journal");
            output.IgnoreWrite=true;
            check(Switch("game")?.Contains("未确认")==true,"unacknowledged write cannot pass routing verification");
            output.IgnoreWrite=false;
            Switch("game");
            output.Roles[0]="manual";
            check(Switch("game")==null&&Switch(null)==null&&output.Roles[0]=="manual"&&output.Roles[1]=="right","external selection wins on release");

            // Run the full decision path with the two sessions of one client.
            StateStore.Folder=Path.Combine(old,"group-check");
            var api=new Output{RejectRead=true};
            using var grouped=new PlaybackPolicy(api);
            var state=new MixerState{RuleEdits={{"douyin.exe","media"}}};
            state.Speakers[2].Endpoint="virt";
            var oldSession=new Session(0xFFFFFFF0,"douyin.exe","headset",SessionPath:@"C:\Test\douyin.exe");
            var active=oldSession with {Pid=0xFFFFFFF1,Audible=true};
            var scan=new Snapshot([new("virt","Media",false,true,false)],[oldSession,active]);
            List<string> errors=[];
            grouped.Reconcile(scan,state,errors);
            check(errors.Count==1&&errors[0].Contains("读取播放偏好")&&api.Writes==0&&api.Reads==1&&grouped.Mismatch("douyin.exe"),
                "one actionable error, no mismatch warning on failed initial read");
            errors.Clear();
            api.RejectRead=false;
            api.RejectWrite=true;
            grouped.Reconcile(scan,state,errors);
            check(errors.Count==1&&errors[0].Contains("切换普通输出")&&api.Writes==1,"write error is not duplicated for roles or helpers");
            errors.Clear();
            api.RejectWrite=false;
            grouped.Reconcile(scan,state,errors);
            check(errors.Count==0&&api.Writes==3&&api.Roles.All(r=>r.Contains("virt"))&&!grouped.Mismatch("douyin.exe"),
                "retry after failed write applies the selected Media device once per role");
            grouped.Reconcile(scan with { Apps=[oldSession,active with {Device="virt"}] },state,errors);
            check(errors.Count==0&&api.Writes==3,"verified active session does not churn output preferences");
            state.Speakers[2].Endpoint="";
            grouped.Reconcile(scan,state,errors);
            check(errors.Count==0&&api.Roles.All(r=>r=="")&&!grouped.Pending,"unavailable endpoint releases both roles");
        }
        finally {StateStore.Folder=old;}
    }
}
