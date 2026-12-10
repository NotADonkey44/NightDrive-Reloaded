using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading.Tasks;

internal static class ShaderWorkers {
    // .NET Framework can report the system processor count even for a restricted process.
    internal static int Capacity() {
        int n = Environment.ProcessorCount;
        using (var p = Process.GetCurrentProcess()) {
            ulong mask = unchecked((ulong)p.ProcessorAffinity.ToInt64());
            int available = 0;
            while (mask != 0) { mask &= mask - 1; available++; }
            if (available > 0) n = Math.Min(n, available);
        }
        return Math.Max(1,n);
    }
    internal static int Slots(int cpu, int batches, bool carriers) {
        return Math.Min(batches, carriers ? (int)Math.Ceiling(Math.Sqrt(cpu)) : cpu);
    }
    // Keep each live slot's grant monotonic as peers retire; split the released
    // share among the least-provisioned survivors, never oversubscribing CPU.
    internal static void Allocate(int cpu, int[] grants) {
        int free = cpu - grants.Where(v=>v>=0).Sum();
        while(free-- > 0) {
            int best=-1;
            for(int i=0;i<grants.Length;i++) if(grants[i]>=0 && (best<0||grants[i]<grants[best])) best=i;
            if(best<0) break;
            grants[best]++;
        }
    }
    internal sealed class Progress {
        static readonly Regex Line=new Regex(@"^(\d+) shaders in the cache, (?:(\d+) do not translate, )?\d+ s$");
        internal long Cached, Unsupported;
        internal sealed class Batch {internal long cached;internal bool finished;internal bool Finished {get{return finished;}}}
        internal bool Update(Batch b,string s) {
            var m=Line.Match(s);if(!m.Success)return false;
            long n=long.Parse(m.Groups[1].Value);Cached+=Math.Max(0,n-b.cached);b.cached=Math.Max(b.cached,n);
            if(m.Groups[2].Success&&!b.finished){Unsupported+=long.Parse(m.Groups[2].Value);b.finished=true;}
            return true;
        }
    }
    internal static void Compile(Engine e,List<string[]> batches,string tmp,int cpu,bool carriers) {
        int slots=Slots(cpu,batches.Count,carriers),next=0,complete=0;
        var grants=new int[slots];var gate=new object();var totals=new Progress();var clock=Stopwatch.StartNew();
        Action distribute=()=>{
            var old=(int[])grants.Clone();Allocate(cpu,grants);
            for(int i=0;i<slots;i++) if(grants[i]>0&&grants[i]!=old[i]){
                string dest=Path.Combine(tmp,"grant-"+i);File.WriteAllText(dest+".new",grants[i].ToString());
                if(File.Exists(dest))File.Replace(dest+".new",dest,null);else File.Move(dest+".new",dest);
            }
        };
        distribute();e.Say(String.Format("Shader build: {0} logical CPUs available, {1} compiler processes, {2} batches. CPU slots are shared across active batches.",cpu,slots,batches.Count));
        Action report=()=>e.Say(String.Format("Shader inputs: {0:N0} cached or compiled; {1:N0} reported unsupported; {2}/{3} batches complete.",totals.Cached,totals.Unsupported,complete,batches.Count));
        var tasks=Enumerable.Range(0,slots).Select(slot=>Task.Factory.StartNew(()=>{
            try{while(true){string[] batch;int idx;lock(gate){if(next>=batches.Count)break;idx=next++;batch=batches[idx];}
                var state=new Progress.Batch();var args=new[]{"shaders","--jobs",cpu.ToString()}.Concat(batch).ToArray();
                int rc=e.RunCompiler(args,Path.Combine(tmp,"grant-"+slot),s=>{lock(gate){
                    if(!totals.Update(state,s)){e.Say("[batch "+(idx+1)+"] "+s);return;}
                    if(clock.ElapsedMilliseconds>=500){report();clock.Restart();}
                }});
                if(rc!=0||!state.Finished)throw new IOException("Shader batch "+(idx+1)+" did not finish normally: "+rc);
                lock(gate){complete++;}
            }}finally{lock(gate){grants[slot]=-1;distribute();}}
        },System.Threading.CancellationToken.None,TaskCreationOptions.LongRunning,TaskScheduler.Default)).ToArray();
        Task.WaitAll(tasks);report();e.Say("Counts include cache hits and may include inputs repeated across batches.");
        if(totals.Cached==0)throw new IOException("No translatable shaders found.");
    }
}
