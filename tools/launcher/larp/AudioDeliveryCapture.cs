using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using System.Xml;
using System.Xml.Linq;

// An owned Windows audio ETW session, never a shared WPR session. It captures
// delivery metadata, not PCM or microphone content, and stops independently
// after two minutes even if the title remains running.
internal sealed class AudioDeliveryCapture {
    internal const string Choice="audio-delivery-capture";
    const string Keywords="0x1E00000000000000";
    readonly object gate=new object();
    readonly string session;
    readonly Action<string> output;
    readonly Func<string,string[],Task<(int Exit,string Text)>> run;
    Task start,stop;
    Process watchdog;
    readonly bool nativeTools;
    bool closing,started;
    internal string Name {get;}="NightDriveAudio-"+Guid.NewGuid().ToString("N");
    internal string Folder {get;}
    internal string Etl=>Path.Combine(Folder,"audio.etl");
    internal string Xml=>Path.Combine(Folder,"audio.xml");

    internal AudioDeliveryCapture(string session,Action<string> output,
        Func<string,string[],Task<(int Exit,string Text)>> run=null) {
        this.session=Path.GetFullPath(session);this.output=output;
        this.run=run??RunTool;nativeTools=run==null;
        Folder=Path.Combine(this.session,"audio-delivery",DateTime.UtcNow.ToString("yyyyMMdd-HHmmss")+"-"+Guid.NewGuid().ToString("N").Substring(0,8));
    }

    internal static bool IsAudioStart(string line)=>
        line.Contains("audio: PCM/Opus feeder identified")||
        line.Contains("audio: packet feeder detected")||
        line.Contains("XMA decoder: threads")||
        line.Contains("audio decoder: first packet decoded");

    internal void Observe(string line) {
        if(!IsAudioStart(line))return;
        Start();
    }

    internal Task Start() {
        lock(gate) {
            if(closing)return Task.CompletedTask;
            return start??(start=Task.Run(StartCore));
        }
    }

    async Task StartCore() {
        try {
            Directory.CreateDirectory(Folder);
            var result=await run("logman.exe",new[]{"create","trace",Name,"-p","Microsoft-Windows-Audio",Keywords,"5","-o",Etl,"-ets"}).ConfigureAwait(false);
            started=result.Exit==0;
            File.WriteAllText(Path.Combine(Folder,"recorder.log"),"SESSION "+Name+Environment.NewLine+"START "+result.Exit+Environment.NewLine+result.Text);
            if(!started) {output("Windows audio capture could not start. See "+Path.Combine(Folder,"recorder.log"));return;}
            if(nativeTools)watchdog=StartWatchdog();
            output("Windows audio delivery capture started (metadata only; stops in two minutes): "+Folder);
            // The deadline belongs to this trace only, not to the title.
            _=StopAfterDeadline();
        }catch(Exception ex){
            output("Windows audio capture failed: "+ex.Message);
            if(started) {
                var cleanup=await run("logman.exe",new[]{"stop",Name,"-ets"}).ConfigureAwait(false);
                if(cleanup.Exit==0)started=false;else _=StopAfterDeadline();
            }
        }
    }

    async Task StopAfterDeadline() {
        await Task.Delay(TimeSpan.FromMinutes(2)).ConfigureAwait(false);
        await StopAsync().ConfigureAwait(false);
    }

    internal Task StopAsync() {
        lock(gate) {closing=true;return stop??(stop=Task.Run(StopCore));}
    }

    async Task StopCore() {
        Task pending;
        lock(gate)pending=start;
        if(pending!=null)await pending.ConfigureAwait(false);
        if(!started)return;
        try {
            var result=await run("logman.exe",new[]{"stop",Name,"-ets"}).ConfigureAwait(false);
            File.AppendAllText(Path.Combine(Folder,"recorder.log"),Environment.NewLine+"STOP "+result.Exit+Environment.NewLine+result.Text);
            if(result.Exit!=0) {output("Windows audio capture could not stop its session "+Name+". See "+Path.Combine(Folder,"recorder.log"));return;}
            started=false;
            if(watchdog!=null) {if(!watchdog.HasExited)watchdog.Kill();watchdog.Dispose();watchdog=null;}
            if(!File.Exists(Etl)) {output("Windows audio capture ended without an ETL file: "+Folder);return;}
            var converted=await run("tracerpt.exe",new[]{Etl,"-of","XML","-o",Xml,"-y"}).ConfigureAwait(false);
            File.AppendAllText(Path.Combine(Folder,"recorder.log"),Environment.NewLine+"EXPORT "+converted.Exit+Environment.NewLine+converted.Text);
            if(converted.Exit!=0||!File.Exists(Xml)) {output("Audio ETL saved; XML export failed. See "+Folder);return;}
            WriteSummary(Xml,Path.Combine(Folder,"summary.txt"));
            output("Windows audio delivery capture saved: "+Folder);
        }catch(Exception ex){output("Windows audio capture cleanup failed for "+Name+": "+ex.Message);}
    }

    Process StartWatchdog() {
        // An independent process stops only our GUID-named session if the
        // launcher crashes. The normal timer stops at120s; this backstop allows
        // another30s for normal cleanup and never ends the title process.
        string script="$owner="+Environment.ProcessId+"; for($n=0;$n -lt 150;$n++){ if(!(Get-Process -Id $owner -ErrorAction SilentlyContinue)){break}; Start-Sleep -Seconds 1 }; & \"$env:SystemRoot\\System32\\logman.exe\" stop '"+Name+"' -ets > $null 2>&1";
        var plan=new ProcessStartInfo(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System),"WindowsPowerShell","v1.0","powershell.exe")) {UseShellExecute=false,CreateNoWindow=true};
        foreach(string arg in new[]{"-NoProfile","-NonInteractive","-Command",script})plan.ArgumentList.Add(arg);
        return Process.Start(plan);
    }

    static async Task<(int Exit,string Text)> RunTool(string tool,string[] arguments) {
        var plan=new ProcessStartInfo(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System),tool)) {
            UseShellExecute=false,CreateNoWindow=true,RedirectStandardOutput=true,RedirectStandardError=true
        };
        foreach(string arg in arguments)plan.ArgumentList.Add(arg);
        using(var process=Process.Start(plan)) {
            var stdout=process.StandardOutput.ReadToEndAsync();var stderr=process.StandardError.ReadToEndAsync();
            await process.WaitForExitAsync().ConfigureAwait(false);
            return(process.ExitCode,await stdout.ConfigureAwait(false)+await stderr.ConfigureAwait(false));
        }
    }

    internal static void WriteSummary(string xml,string destination) {
        var counts=new Dictionary<string,long>();long total=0;
        using(var reader=XmlReader.Create(xml,new XmlReaderSettings{DtdProcessing=DtdProcessing.Prohibit})) {
            while(reader.Read()) {
                if(reader.NodeType!=XmlNodeType.Element||reader.LocalName!="Event")continue;
                XElement entry;
                using(var subtree=reader.ReadSubtree())entry=XElement.Load(subtree);
                var system=entry.Elements().FirstOrDefault(e=>e.Name.LocalName=="System");
                if(system==null)continue;
                string provider=system.Elements().FirstOrDefault(e=>e.Name.LocalName=="Provider")?.Attribute("Guid")?.Value??"unknown";
                string id=system.Elements().FirstOrDefault(e=>e.Name.LocalName=="EventID")?.Value??"unknown";
                string key=provider+" event "+id;
                counts[key]=counts.TryGetValue(key,out long n)?n+1:1;total++;
            }
        }
        File.WriteAllLines(destination,new[]{"Windows audio delivery metadata; no recorded sound content.",
            "Events: "+total,"Counts are not underrun diagnoses. Inspect audio.xml event times, fields and process/thread identities alongside play.log."}
            .Concat(counts.OrderBy(c=>c.Key,StringComparer.Ordinal).Select(c=>c.Key+": "+c.Value)));
    }

    internal static string NativeTest(string scratch,Action<string> output) {
        var capture=new AudioDeliveryCapture(scratch,output);
        try {
            capture.Start().GetAwaiter().GetResult();
            if(!capture.started)throw new IOException("Windows audio ETW session did not start.");
            // A source-generated silent PCM stream exercises the real Windows
            // output path. It records no microphone or title audio content.
            using(var memory=new MemoryStream()) {
                using(var writer=new BinaryWriter(memory,System.Text.Encoding.ASCII,true)) {
                    const int bytes=48000*2*2;
                    writer.Write(System.Text.Encoding.ASCII.GetBytes("RIFF"));writer.Write(bytes+36);
                    writer.Write(System.Text.Encoding.ASCII.GetBytes("WAVEfmt "));writer.Write(16);
                    writer.Write((ushort)1);writer.Write((ushort)2);writer.Write(48000);writer.Write(192000);
                    writer.Write((ushort)4);writer.Write((ushort)16);
                    writer.Write(System.Text.Encoding.ASCII.GetBytes("data"));writer.Write(bytes);writer.Write(new byte[bytes]);
                }
                memory.Position=0;
                using(var player=new System.Media.SoundPlayer(memory))player.PlaySync();
            }
        }finally {capture.StopAsync().GetAwaiter().GetResult();}
        if(!File.Exists(capture.Etl)||!File.Exists(capture.Xml))throw new IOException("Audio trace stop or export failed.");
        return capture.Folder;
    }

    internal static void SelfTest(string scratch) {
        if(IsAudioStart("pipelines: startup warmup complete"))throw new Exception("Pipeline warmup would trigger audio capture");
        if(!IsAudioStart("audio: PCM/Opus feeder identified")||!IsAudioStart("XMA decoder: threads"))throw new Exception("Audio capture misses playback start");
        var calls=new List<string[]>();
        Func<string,string[],Task<(int Exit,string Text)>> tool=(name,args)=> {
            lock(calls)calls.Add(new[]{name}.Concat(args).ToArray());
            if(name=="logman.exe"&&args[0]=="create")File.WriteAllText(args[Array.IndexOf(args,"-o")+1],"ETL fixture");
            if(name=="tracerpt.exe")File.WriteAllText(args[Array.IndexOf(args,"-o")+1],"<Events><Event><System><Provider Guid='test'/><EventID>7</EventID></System></Event></Events>");
            return Task.FromResult((0,"test"));
        };
        var capture=new AudioDeliveryCapture(scratch,_=>{},tool);
        capture.Observe("pipelines: startup warmup complete");
        capture.Observe("audio: PCM/Opus feeder identified");capture.Observe("XMA decoder: threads");
        Task.WhenAll(capture.StopAsync(),capture.StopAsync()).GetAwaiter().GetResult();
        if(calls.Count!=3||calls.Count(c=>c[0]=="logman.exe"&&c[1]=="create")!=1||calls.Count(c=>c[0]=="logman.exe"&&c[1]=="stop")!=1)
            throw new Exception("Audio trace start/stop is not exactly once");
        if(calls[0][3]!=capture.Name||calls[1][2]!=capture.Name)throw new Exception("Audio capture would stop another session");
        if(!File.ReadAllText(Path.Combine(capture.Folder,"summary.txt")).Contains("test event 7: 1"))throw new Exception("Audio metadata export lost its event");
        var unused=new AudioDeliveryCapture(scratch,_=>{},tool);unused.StopAsync().GetAwaiter().GetResult();unused.Observe("XMA decoder: threads");
        if(calls.Count!=3)throw new Exception("Closed audio capture started after Play ended");
        var denied=new AudioDeliveryCapture(scratch,_=>{},(name,args)=>Task.FromResult((5,"access denied")));
        denied.Start().GetAwaiter().GetResult();denied.StopAsync().GetAwaiter().GetResult();
        if(File.Exists(denied.Etl))throw new Exception("Denied audio capture fabricated a trace");
    }
}
