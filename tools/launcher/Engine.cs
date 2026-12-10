using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Runtime.InteropServices;
using System.Windows.Forms;

internal sealed class Engine {
 internal static readonly string Root=AppDomain.CurrentDomain.BaseDirectory, Runtime=RuntimeStore.Locate(), Exe=Path.Combine(Runtime,"victory.exe");
 internal const string Pin="E25B8D36AE08F04480B6F4B94DD682286C8FD7B6119F2AED81A2C7ED65F429F3";
 internal readonly string Home, Game, Cache; internal readonly bool Stock; internal readonly Dictionary<string,string> Env; internal readonly Action<string> Log; readonly object gate=new object(); readonly string logFile;
 internal Engine(string game,string home,Action<string> log,bool stock=false) { Stock=stock; Game=Path.GetFullPath(game);Home=home;Cache=Path.Combine(home,"cache");Directory.CreateDirectory(Home);Directory.CreateDirectory(Cache);Log=log;logFile=Path.Combine(Home,"session-"+DateTime.Now.ToString("yyyyMMdd-HHmmss-fff")+".log"); Env=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase); if(!Stock)foreach(string line in File.ReadAllLines(Path.Combine(Root,"defaults.ini")))Option(line); Env["VICTORY_HOME"]=Home;Env["VICTORY_DATA_DIR"]=Path.Combine(SharedGameData.Root(Path.GetDirectoryName(Path.GetDirectoryName(Path.GetDirectoryName(Home))),Path.GetFileName(Home)),"data");Env["VICTORY_CACHE_DIR"]=Cache;Env["VICTORY_GAME_DIR"]=Game;Env["VICTORY_STREAMLINE_DIR"]=Path.Combine(Runtime,"streamline");Env["VICTORY_DXC"]=Runtime;Env["VICTORY_DXIL"]=Path.Combine(Runtime,"dxil.dll");Env["NO_COLOR"]="1"; }
 internal void Option(string line){if(String.IsNullOrWhiteSpace(line)||line.TrimStart().StartsWith("#"))return;int n=line.IndexOf('=');if(n<1||!Regex.IsMatch(line.Substring(0,n),@"^VICTORY_[A-Z0-9_]+$"))throw new ArgumentException("Expected VICTORY_NAME=value: "+line);Env[line.Substring(0,n)]=line.Substring(n+1);}
 internal static string Hash(string file){using(var h=SHA256.Create())using(var f=File.OpenRead(file))return BitConverter.ToString(h.ComputeHash(f)).Replace("-","");}
 internal void Say(string s){if(s==null)return;lock(gate){File.AppendAllText(logFile,s+Environment.NewLine);}Log(s);}
 internal static string Quote(string a){return "\""+Regex.Replace(a,"(\\\\*)(\"|$)",m=>new string('\\',m.Groups[1].Length*2)+(m.Groups[2].Length>0?"\\\"":""))+"\"";}
 internal ProcessStartInfo Plan(params string[] args){var p=new ProcessStartInfo(Exe,String.Join(" ",args.Select(Quote))){UseShellExecute=false,WorkingDirectory=Home,RedirectStandardError=true,RedirectStandardOutput=true,CreateNoWindow=true};foreach(string k in p.EnvironmentVariables.Keys.Cast<string>().Where(k=>k.StartsWith("VICTORY_",StringComparison.OrdinalIgnoreCase)).ToArray())p.EnvironmentVariables.Remove(k);foreach(var e in Env)p.EnvironmentVariables[e.Key]=e.Value;p.EnvironmentVariables.Remove("RUST_LOG");if(!Stock){
  p.EnvironmentVariables["VICTORY_EXPLICIT_PROFILE"]="1";
  // Keep the exact tested Hydra executable and activate both proven paths in every custom plan.
  p.EnvironmentVariables["VICTORY_REFRESH_BATCH"]="1";
  p.EnvironmentVariables["VICTORY_REMAP_LONG_HISTORY"]="1";
 }return p;}
 internal string[] PlayArguments(string model){var title=Path.Combine(Game,"game_scarlett_master.exe");return Stock?new[]{"play",title}:new[]{"run",title,"--console",model,"--execute"};}
 internal static string PlaySettings(ProcessStartInfo plan){
  // Allowlist: do not copy paths or arbitrary Expert values into the diagnostic header.
  var keys="MENU_CONSOLE NATIVE_1440P RENDER_1080P DLSS DLSS_MODE DLSS_PRESET FRAMEGEN HW_RT DSTORAGE_IO FILE_BACKED_PAGES SOFT_VIEWS TITLE_MEMORY VRAM_BUDGET_MB WINDOWS_BAR_MB TEXTURE_ROOM_PERCENT TEXTURE_STAGE_MS TEXTURE_NO_WAIT SMALL_WHEN_FULL KEEP_SHOWN UPLOAD_AHEAD POOL_TRIM GPU_DETILE POOL_SMALL LEVELS_ON_DEMAND SAMPLED_MARKS CARD_WINDOWS_IDLE_MS PAINTED_EVERY SLOT_EVICT SLOT_EVICT_PERCENT TEXTURE_SOFT_MB VRAM_DISCARD_TEXTURES REFRESH_BATCH REMAP_LONG_HISTORY JOIN_PARTS THIN RELAY INPLACE_VIEW CARD_STEPS PAGES_ON_CARD DSTORAGE_HOMES HOMES_UNSHOWN HOMES_EVICT HOMES_EVICT_FRAMES WINDOW_ALIAS WINDOW_STICKY_S SANDBAR_SHADER_OPT CNF_SHARED_ALLOCATORS CNF_TEXHEAP CNF_HEAP_FEED CNF_DSTORAGE_CACHE CNF_TEX_DISCARD".Split(' ');
  return String.Join(" ",keys.Select(key=>key+"="+SettingValue(plan.EnvironmentVariables["VICTORY_"+key])));
 }
 static string SettingValue(string value){return value==null?"(unset)":value.Length==0?"(empty)":
  Regex.IsMatch(value,@"\A[a-zA-Z0-9_.+\-]{1,32}\z")?value:"(custom)";}
 internal int Run(string[] args,bool borderless=false,Action<string> inspect=null){
  var plan=Plan(args);
  if(!Stock&&args.Length>0&&args[0]=="run"&&args.Contains("--execute")){
   Say("Night Drive runtime: "+Pin.Substring(0,12));
   Say("Victory custom (launch settings): "+PlaySettings(plan));
  }
  return Execute(plan,borderless,s=>{Say(s);if(inspect!=null)inspect(s);});
 }
 internal int RunCompiler(string[] args,string grant,Action<string> line){var start=Plan(args);start.EnvironmentVariables["VICTORY_SHADER_WORKER_GRANT"]=grant;return Execute(start,false,line);}
 int Execute(ProcessStartInfo start,bool borderless,Action<string> line){using(var p=new Process()){p.StartInfo=start;DataReceivedEventHandler read=(s,e)=>{if(e.Data!=null)line(e.Data);};p.OutputDataReceived+=read;p.ErrorDataReceived+=read;p.Start();p.BeginOutputReadLine();p.BeginErrorReadLine();while(borderless&&!p.WaitForExit(250)){p.Refresh();if(Fullscreen(p.MainWindowHandle)){Say("Borderless fullscreen applied.");break;}}p.WaitForExit();return p.ExitCode;}}
 [DllImport("user32",EntryPoint="SetWindowLongPtrW")] static extern IntPtr Style(IntPtr h,int i,IntPtr v);
 [DllImport("user32")] static extern bool SetWindowPos(IntPtr h,IntPtr z,int x,int y,int w,int ht,uint flags);
 internal static bool Fullscreen(IntPtr h){if(h==IntPtr.Zero)return false;var r=Screen.FromHandle(h).Bounds;Style(h,-16,new IntPtr(0x90000000L));return SetWindowPos(h,IntPtr.Zero,r.X,r.Y,r.Width,r.Height,0x64);}
 internal void Check(params string[] a){int rc=Run(a);if(rc!=0)throw new IOException(a[0]+" exited with code "+rc);}
 internal void Rotate(string p){string dest=p+".previous-"+Guid.NewGuid().ToString("N");if(File.Exists(p))File.Move(p,dest);else if(Directory.Exists(p))Directory.Move(p,dest);else return;Say("Previous cache retained: "+dest);}
 internal sealed class QueueInfo {internal int Known,Done,Bad,Remaining; internal string Fingerprint;
 internal string Label(){return String.Format("{0:N0} recipes · {1:N0} ready · {2:N0} builds left · {3:N0} skipped",Known,Done,Remaining,Bad);}}
 internal bool AllKnown, IncludeCompute;
 internal string[] Scoped(params string[] args){return AllKnown?args.Concat(new[]{"--all"}).ToArray():IncludeCompute?args.Concat(new[]{"--used"}).ToArray():args;}
 // Only pipeline preparation and its preview use library-backed receipts.
 internal ProcessStartInfo PipelinePlan(params string[] args){var start=Plan(Scoped(args));start.EnvironmentVariables["VICTORY_WARM_SHARED"]="1";if(IncludeCompute)start.EnvironmentVariables["VICTORY_PRELOAD_COMPUTE"]="1";return start;}
 internal QueueInfo Preview(){var start=PipelinePlan("pipeline-status","--runtime",Exe);QueueInfo q=null;var diag=new StringBuilder();int rc=Execute(start,false,s=>{var m=Regex.Match(s,@"^PLAN (\d+) (\d+) (\d+) (\d+) ([a-f0-9]+)$");lock(diag){if(m.Success)q=new QueueInfo{Known=int.Parse(m.Groups[1].Value),Done=int.Parse(m.Groups[2].Value),Bad=int.Parse(m.Groups[3].Value),Remaining=int.Parse(m.Groups[4].Value),Fingerprint=m.Groups[5].Value};else diag.AppendLine(s);}});if(rc!=0||q==null)throw new IOException("Could not inspect pipeline queue: "+diag.ToString());return q;}
 internal string StarterPack { get { return Path.Combine(Root,"starter-pipelines.vrecipe"); } }
 internal bool CanAddRecipePack { get { var dir=Path.Combine(Cache,"pipelines");return !File.Exists(Path.Combine(dir,"known-pipelines.bin"))&&!File.Exists(Path.Combine(dir,"known-shaders.bin")); } }
 internal void RecipePack(bool import,string file) {
  string last=null;
  var rc=Run(new[]{import?"import-pipeline-seed":"export-pipeline-seed",file},false,line=>{if(line.StartsWith("Error:",StringComparison.Ordinal))last=line.Substring(6).Trim();});
  if(rc!=0)throw new IOException(last??"Could not "+(import?"load":"share")+" the recipe pack. See Activity for details.");
 }
 internal void AddStarterPack(){if(CanAddRecipePack&&File.Exists(StarterPack))RecipePack(true,StarterPack);}
 internal void Pipelines(bool rebuild){string dir=Path.Combine(Cache,"pipelines");string book=Path.Combine(dir,"known-pipelines.bin");if(!File.Exists(book)||new FileInfo(book).Length==0)throw new InvalidOperationException("No recorded pipeline recipes yet. Play a scene first, then return here to warm its pipelines.");if(rebuild){Rotate(Path.Combine(dir,"adapters"));Rotate(Path.Combine(dir,"host-pipelines.bin"));Rotate(Path.Combine(dir,"host-pipelines.preloaded"));Rotate(Path.Combine(dir,"host-pipelines.next"));Rotate(Path.Combine(dir,"warm-done.txt"));}string empty=Directory.CreateDirectory(Path.Combine(Home,"empty-"+Guid.NewGuid().ToString("N"))).FullName;try{
 int stored=-1,attempted=-1;
 Action<string> report=line=>{
  Say(line);
  var m=Regex.Match(line,@"^(\d+) of (\d+) in the pipeline library in ");
  if(m.Success){stored=int.Parse(m.Groups[1].Value);attempted=int.Parse(m.Groups[2].Value);}
 };
 var start=PipelinePlan("preload",empty);
 start.EnvironmentVariables["VICTORY_WARM_DIRECT"]=AllKnown?"0":"1";
 int rc=Execute(start,false,report);
 if(rc!=0&&!AllKnown){
  Say("The direct warm could not finish. Retrying with isolated pipeline workers.");
  stored=attempted=-1;
  start=PipelinePlan("preload",empty);start.EnvironmentVariables["VICTORY_WARM_DIRECT"]="0";
  rc=Execute(start,false,report);
 }
 if(rc!=0)throw new IOException("Pipeline preparation exited with code "+rc+". See the session log for the runtime error.");
 if(stored<0)throw new IOException("Victory did not report the pipeline library result. See the session log.");
 Say(stored==attempted?String.Format("Startup library: {0:N0} of {1:N0} selected recipes available. For details, see the preparation log.",stored,attempted):String.Format("Startup library: {0:N0} of {1:N0} selected recipes available. For details, see the preparation log. Some pipelines could not be prepared; see this session’s log.",stored,attempted));
 }finally{Directory.Delete(empty);}}
 internal void Shaders(bool rebuild,string source){var files=new List<string>();string archive=Path.Combine(Game,"shaders.rpf");if(String.IsNullOrWhiteSpace(source)){if(File.Exists(archive))files.Add(archive);files.AddRange(Directory.GetFiles(Game,"*.exe"));files.AddRange(Directory.GetFiles(Game,"*.dll"));foreach(var ext in new[]{"*.sgd5","*.dxbc"})files.AddRange(Directory.GetFiles(Game,ext,SearchOption.AllDirectories));}else files.AddRange(Directory.GetFiles(source,"*",SearchOption.AllDirectories));if(files.Count==0)throw new IOException("No shader inputs found.");string tmp=Directory.CreateDirectory(Path.Combine(Home,"inputs-"+Guid.NewGuid().ToString("N"))).FullName;try{if(files.Contains(archive)&&new FileInfo(archive).Length<int.MaxValue){var parts=SplitArchive(archive,tmp,ShaderWorkers.Capacity());if(parts.Count>1){files.Remove(archive);files.AddRange(parts);}}if(rebuild)Rotate(Path.Combine(Cache,"shaders"));var batches=new List<string[]>();var batch=new List<string>();int length=0;int perBatch=Math.Min(64,(files.Count+ShaderWorkers.Capacity()-1)/ShaderWorkers.Capacity());foreach(string f in files.OrderByDescending(f=>new FileInfo(f).Length)){if(batch.Count>0&&(length+f.Length>22000||batch.Count>=perBatch)){batches.Add(batch.ToArray());batch.Clear();length=0;}batch.Add(f);length+=f.Length+3;if(!String.IsNullOrEmpty(Path.GetDirectoryName(f))&&(Path.GetDirectoryName(f)==tmp||new FileInfo(f).Length>1048576)){batches.Add(batch.ToArray());batch.Clear();length=0;}}if(batch.Count>0)batches.Add(batch.ToArray());if(batches.Count==1&&files.Count>1)batches=files.Select(f=>new[]{f}).ToList();ShaderWorkers.Compile(this,batches,tmp,ShaderWorkers.Capacity(),files.Any(f=>new FileInfo(f).Length>1048576));}finally{Directory.Delete(tmp,true);}}
 // Use Victory's SGD5 size checks. Split after complete records only. Leave mixed raw-DXBC carriers intact.
 internal static List<string> SplitArchive(string file,string dir,int partitions){byte[] d=File.ReadAllBytes(file);var cuts=new List<int>{0};bool sgd=false;int stride=Math.Max(1,d.Length/partitions);for(int i=0;i+4<=d.Length;i++){if(d[i]==68&&d[i+1]==88&&d[i+2]==66&&d[i+3]==67)return new List<string>();if(d[i]==83&&d[i+1]==71&&d[i+2]==68&&d[i+3]==53)sgd=true;if(i>=6&&i+12<=d.Length&&d[i]==231&&d[i+1]==220&&d[i+2]==13&&d[i+3]==0){uint n=BitConverter.ToUInt32(d,i-4);if(n>=12&&n<=d.Length-i&&BitConverter.ToUInt32(d,i+4)==n&&BitConverter.ToUInt32(d,i+8)<=64*1024*1024){int end=i+(int)n;if(end-cuts.Last()>=stride&&d.Length-end>=stride/2)cuts.Add(end);i=end-1;}}}var paths=new List<string>();if(!sgd||cuts.Count==1)return paths;cuts.Add(d.Length);for(int i=1;i<cuts.Count;i++){string f=Path.Combine(dir,i+".sgd5");using(var w=File.Create(f)){w.Write(Encoding.ASCII.GetBytes("SGD5"),0,4);w.Write(d,cuts[i-1],cuts[i]-cuts[i-1]);}paths.Add(f);}return paths;}
}
