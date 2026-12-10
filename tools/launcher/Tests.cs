using System.Linq;using System;using System.IO;using System.Windows;using System.Windows.Controls;using System.Windows.Media;using System.Windows.Media.Imaging;
internal static class Tests {
 static void CheckScheduling(){
 foreach(int cpu in new[]{1,2,4,12,32,64}){
 int slots=ShaderWorkers.Slots(cpu,100,true);int[] grants=new int[slots];
 for(int pos=0;pos<slots;pos++){ShaderWorkers.Allocate(cpu,grants);int total=0;for(int i=pos;i<slots;i++){if(grants[i]<1)throw new Exception("Empty grant");total+=grants[i];}if(total!=cpu)throw new Exception("Wrong grant total");grants[pos]=-1;}}
 var p=new ShaderWorkers.Progress();var a=new ShaderWorkers.Progress.Batch();var b=new ShaderWorkers.Progress.Batch();
 p.Update(a,"2000 shaders in the cache, 6 s");p.Update(b,"1000 shaders in the cache, 8 s");p.Update(a,"1000 shaders in the cache, 6 s");p.Update(a,"2010 shaders in the cache, 3 do not translate, 9 s");p.Update(b,"1002 shaders in the cache, 1 do not translate, 9 s");if(p.Cached!=3012||p.Unsupported!=4||!a.Finished||!b.Finished)throw new Exception("Interleaved progress mismatch");
 }
 static void CheckSandBarPreset(Launcher u){
  var console=(ComboBox)u.View.FindName("Console");
  foreach(int profile in new[]{0,1}){
   console.SelectedIndex=profile;
   foreach(string cmd in new[]{"run","shaders","preload","warm","pipeline-status"}){
    var env=u.Setup(line=>{}).Plan(cmd).EnvironmentVariables;
    if(env["VICTORY_POOL_MIRROR"]!=(profile==0?"2199":"1277")||env["VICTORY_POOL_SMALL"]!="1"||env["VICTORY_POOL_COHERENT_NARROW"]!="1"||env["VICTORY_STREAM_BOUND"]!="1"||env["VICTORY_DSTORAGE_IO"]!="windows-batch"||env["VICTORY_FENCED_STAGING_REUSE"]!="1")throw new Exception("SandBar settings did not reach "+cmd);
   }
  }
  console.SelectedIndex=0;
  Console.WriteLine("SandBar memory defaults and native DirectStorage verified for Play and preparation.");
 }
 static void CheckStockProfile(Launcher u,string tmp){
  var pick=(ComboBox)u.View.FindName("RuntimeProfile");
  ((TextBox)u.View.FindName("Extra")).Text="VICTORY_KEEP_RAM_GB=0";
  var custom=u.Setup(line=>{});
  pick.SelectedIndex=1;
  var stock=u.Setup(line=>{});
  if(!stock.Stock||stock.Home==custom.Home||stock.PlayArguments("series-s")[0]!="play"||stock.PlayArguments("series-s").Length!=2)throw new Exception("Stock must use SandBar Play and a separate cache");
  foreach(var cmd in new[]{"play","shaders","preload","pipeline-status"}){
   var env=stock.Plan(cmd).EnvironmentVariables;
   if(new[]{"VICTORY_KEEP_RAM_GB","VICTORY_EXPLICIT_PROFILE","VICTORY_DSTORAGE_IO","VICTORY_POOL_MIRROR"}.Any(env.ContainsKey))throw new Exception("Custom settings reached stock "+cmd);
  }
  typeof(Launcher).GetMethod("Save",System.Reflection.BindingFlags.Instance|System.Reflection.BindingFlags.NonPublic).Invoke(u,null);
  if(!new Launcher(Path.Combine(tmp,"settings.xml")).Setup(line=>{}).Stock)throw new Exception("Stock profile did not persist");
  pick.SelectedIndex=0;
  if(u.Setup(line=>{}).Env["VICTORY_KEEP_RAM_GB"]!="0")throw new Exception("Switching profiles discarded custom settings");
  ((TextBox)u.View.FindName("Extra")).Clear();
  Console.WriteLine("Stock Play and preparation use upstream defaults, a separate cache, and preserve custom settings.");
 }
 static void CheckCpuVram(Launcher u){
  var box=(CheckBox)u.View.FindName("DisableCpuVram");
  if(box.IsChecked==true)throw new Exception("BAR comparison starts disabled");
  var extra=(TextBox)u.View.FindName("Extra");
  string[] keys={"VICTORY_WINDOWS_BAR_MB","VICTORY_SEND_BAR","VICTORY_WC_BAR"};
  foreach(string cmd in new[]{"run","shaders","preload","warm","pipeline-status"}){
   box.IsChecked=false;extra.Clear();
   if(Env.Of(u.Setup(line=>{}).Plan(cmd), keys[0])!="4096")throw new Exception("Existing BAR budget changed for "+cmd);
   extra.Text=keys[0]+"=2048\n"+keys[1]+"=1\n"+keys[2]+"=smart";
   box.IsChecked=true;
   var off=u.Setup(line=>{}).Plan(cmd).EnvironmentVariables;
   if(keys.Any(k=>off[k]!="0"))throw new Exception("CPU-mapped VRAM still enabled for "+cmd);
   box.IsChecked=false;
   var on=u.Setup(line=>{}).Plan(cmd).EnvironmentVariables;
   if(on[keys[0]]!="2048"||on[keys[1]]!="1"||on[keys[2]]!="smart")throw new Exception("Advanced BAR choices not restored for "+cmd);
  }
  extra.Clear();box.IsChecked=true;
  Console.WriteLine("CPU-mapped VRAM toggle checked for Play and all preparation commands.");
 }
 static void CheckExactWave64(Launcher u,string tmp){
  var box=(CheckBox)u.View.FindName("ExactWave64");
  var rays=(ComboBox)u.View.FindName("Rays");int earlier=rays.SelectedIndex;
  rays.SelectedIndex=0;
  foreach(string cmd in new[]{"run","shaders","preload","warm","pipeline-status"}){
   box.IsChecked=false;
   if(u.Setup(line=>{}).Plan(cmd).EnvironmentVariables.ContainsKey("VICTORY_EXACT64"))throw new Exception("Off must leave exact lowering unset for "+cmd);
   box.IsChecked=true;
   if(Env.Of(u.Setup(line=>{}).Plan(cmd), "VICTORY_EXACT64")!=Launcher.ExactWave64Reflections)throw new Exception("Wrong exact reflection scope in "+cmd);
  }
  rays.SelectedIndex=2;box.IsChecked=false;
  foreach(string cmd in new[]{"run","shaders","preload","pipeline-status"}){
   var auto=u.Setup(line=>{}).Plan(cmd).EnvironmentVariables;
   if(auto["VICTORY_EXACT64"]!=Launcher.ExactWave64Reflections||auto["VICTORY_HW_RT_REFIT"]!="1"||auto["VICTORY_RAYMISS_KEEP"]!="1"||auto.ContainsKey("VICTORY_HWRT_FREEZE")||auto.ContainsKey("VICTORY_HWRT_EVENTS"))throw new Exception("Wrong automatic DXR configuration in "+cmd);
  }
  rays.SelectedIndex=earlier;box.IsChecked=true;
  var old=Path.Combine(tmp,"legacy-exact.xml");
  new System.Xml.Linq.XElement("profile",new System.Xml.Linq.XElement("game",tmp),new System.Xml.Linq.XElement("extra","VICTORY_EXACT64="+Launcher.ExactWave64Reflections+"\nVICTORY_WINDOWS_BAR_MB=2048")).Save(old);
  var migrated=new Launcher(old);
  var migratedBox=(CheckBox)migrated.View.FindName("ExactWave64");
  if(migratedBox.IsChecked!=true)throw new Exception("Existing three-shader flag did not migrate");
  migratedBox.IsChecked=false;
  var env=migrated.Setup(line=>{}).Plan("run").EnvironmentVariables;
  if(env.ContainsKey("VICTORY_EXACT64")||env["VICTORY_WINDOWS_BAR_MB"]!="2048")throw new Exception("Migration did not preserve unrelated overrides or exact-off state");
  Console.WriteLine("Exact Wave64 checkbox verified for Play and preparation, including legacy three-shader migration.");
 }
 static void CheckPipelinePlan(Engine e){
  foreach(bool all in new[]{false,true})foreach(bool compute in new[]{false,true}){
   e.AllKnown=all;e.IncludeCompute=compute;
   var warm=e.PipelinePlan("preload","scratch");
   var status=e.PipelinePlan("pipeline-status","--runtime",Engine.Exe);
   foreach(string key in new[]{"VICTORY_WARM_SHARED","VICTORY_PRELOAD_COMPUTE","VICTORY_HOME","VICTORY_CACHE_DIR","VICTORY_GAME_DIR","VICTORY_EXPLICIT_PROFILE"})
    if(Env.Of(warm, key)!=Env.Of(status, key))throw new Exception("Pipeline preparation differs from preview: "+key);
   if(warm.FileName!=status.FileName||Env.Of(warm, "VICTORY_WARM_SHARED")!="1"||warm.Arguments.Contains("--all")!=all||status.Arguments.Contains("--all")!=all)throw new Exception("Inconsistent pipeline preparation plan");
   if(warm.Arguments.Contains("--used")!=(!all&&compute)||status.Arguments.Contains("--used")!=(!all&&compute)||Env.Of(warm, "VICTORY_PRELOAD_COMPUTE")!=(compute?"1":null))throw new Exception("Inconsistent compute preparation plan");
   var play=e.Plan(e.PlayArguments("series-x")).EnvironmentVariables;
   if(play.ContainsKey("VICTORY_PRELOAD_COMPUTE")||play.ContainsKey("VICTORY_WARM_SHARED"))throw new Exception("Preparation switch leaked into Play");
  }
  e.AllKnown=e.IncludeCompute=false;
 }
 static void CheckSandBarSwitches(Launcher u){
  u.RestoreQuality();
  var switches=new[]{"VICTORY_WINDOW_ALIAS","VICTORY_WINDOW_STICKY_S","VICTORY_SANDBAR_SHADER_OPT"};
  var values=new[]{"1","4","1"};
  foreach(var key in switches)u.SetOption(key,null);
  for(int i=0;i<switches.Length;i++){
   u.SetOption(switches[i],values[i]);
   var e=u.Setup(line=>{});
   foreach(var cmd in new[]{"run","shaders","preload","pipeline-status"}){
    var env=e.Plan(cmd).EnvironmentVariables;
    for(int j=0;j<switches.Length;j++)if(env[switches[j]]!=(i==j?values[j]:null))throw new Exception("SandBar options are not independent in "+cmd);
   }
   u.SetOption(switches[i],null);
  }
 }
 static void CheckCnfSwitches(Launcher u){
  u.RestoreQuality();
  var keys=new[]{"VICTORY_CNF_SHARED_ALLOCATORS","VICTORY_CNF_TEXHEAP","VICTORY_CNF_HEAP_FEED","VICTORY_CNF_DSTORAGE_CACHE","VICTORY_CNF_TEX_DISCARD"};
  var expected=new[]{"1","0","1","1","1"};
  foreach(var cmd in new[]{"run","shaders","preload","pipeline-status"}){
   for(int i=0;i<keys.Length;i++){
    var toggled=expected[i]=="1"?"0":"1";
    u.SetOption(keys[i],toggled);
    var plan=u.Setup(line=>{}).Plan(cmd);
    for(int j=0;j<keys.Length;j++)if(Env.Of(plan, keys[j)]!=(i==j?toggled:expected[j]))throw new Exception("Memory and submission settings are not independent in "+cmd);
    u.SetOption(keys[i],expected[i]);
   }
  }
 }
 static void CheckQuality(Launcher u){
  var expected=new[]{"VICTORY_MENU_CONSOLE=series-x","VICTORY_NATIVE_1440P=1","VICTORY_DLSS_MODE=quality","VICTORY_DLSS_PRESET=l","VICTORY_DSTORAGE_IO=windows-batch","VICTORY_TEXTURE_ROOM_PERCENT=97","VICTORY_FILE_BACKED_PAGES=1","VICTORY_WINDOWS_FILE_BACKED_PAGES=1","VICTORY_TEXTURE_STAGE_MS=24","VICTORY_VRAM_DISCARD_TEXTURES=0","VICTORY_HW_RT=1","VICTORY_FRAMEGEN=1","VICTORY_FRAMEGEN_X=2","VICTORY_KEEP_SHOWN=2","VICTORY_SAMPLED_MARKS=0","VICTORY_WINDOW_ALIAS=1","VICTORY_WINDOW_STICKY_S=0","VICTORY_SANDBAR_SHADER_OPT=1","VICTORY_HWRT_MIN_T=0","VICTORY_CNF_SHARED_ALLOCATORS=1","VICTORY_CNF_TEXHEAP=0","VICTORY_CNF_HEAP_FEED=1","VICTORY_CNF_DSTORAGE_CACHE=1","VICTORY_CNF_TEX_DISCARD=1","VICTORY_FRAME_INTERVAL_US=1000","VICTORY_INPLACE_VIEW=2","VICTORY_RELAY=1","VICTORY_CARD_STEPS=1","VICTORY_JOIN_PARTS=8","VICTORY_THIN=1","VICTORY_LOG=warning"};
  var cmds=new[]{"run","shaders","preload","pipeline-status"};
  foreach(var cmd in cmds){
   var env=u.Setup(line=>{}).Plan(cmd).EnvironmentVariables;
   foreach(var line in expected){var a=line.Split('=');if(env[a[0]]!=a[1])throw new Exception("Quality mismatch in "+cmd+": "+line);}
   foreach(var key in new[]{"VICTORY_TITLE_MEMORY","VICTORY_GPU_DETILE","VICTORY_CARD_WINDOWS_IDLE_MS","VICTORY_VRAM_BUDGET_MB","VICTORY_SMALL_WHEN_FULL","VICTORY_PAINTED_EVERY"})if(env.ContainsKey(key))throw new Exception("Cleared Quality override still present in "+cmd+": "+key);
   foreach(var key in new[]{"VICTORY_REFRESH_BATCH","VICTORY_REMAP_LONG_HISTORY"})if(env[key]!="1")throw new Exception("Missing built-in Hydra setting: "+key);
  }
  var engine=u.Setup(line=>{});
  if(!engine.IncludeCompute||engine.AllKnown)throw new Exception("Quality compute preparation scope is wrong");
  var play=engine.Plan("run","--execute");
  play.EnvironmentVariables["VICTORY_TITLE_MEMORY"]="C:\\private\\path";
  string settings=Engine.PlaySettings(play);
  if(!settings.Contains("TEXTURE_ROOM_PERCENT=97")||!settings.Contains("TITLE_MEMORY=(custom)")||settings.Contains("private")||settings.Contains("CACHE_DIR="))throw new Exception("Unsafe or incomplete Play settings log");
  foreach(var percent in new[]{"96","97"}){
   u.SetOption("VICTORY_TEXTURE_ROOM_PERCENT",percent);
   foreach(var cmd in cmds)if(Env.Of(u.Setup(line=>{}).Plan(cmd), "VICTORY_TEXTURE_ROOM_PERCENT")!=percent)throw new Exception("Texture share did not reach "+cmd+": "+percent);
  }
  u.RestoreQuality();
 }
 static void CheckArenaQuality(Launcher u){
  u.RestoreQuality();
  var quality=u.Setup(line=>{});
  u.RestoreArenaQuality();
  var arena=u.Setup(line=>{});
  if(!arena.IncludeCompute||arena.AllKnown)throw new Exception("Alternative Quality should inherit Quality preparation scope");
  foreach(var cmd in new[]{"run","shaders","preload","pipeline-status"}){
   var expected=quality.Plan(cmd).EnvironmentVariables;
   var actual=arena.Plan(cmd).EnvironmentVariables;
   foreach(var setting in new[]{"PAGES_ON_CARD=1","DSTORAGE_HOMES=1","HOMES_UNSHOWN=1","HOMES_EVICT=1","HOMES_EVICT_FRAMES=60"}){
    var pair=setting.Split('=');var key="VICTORY_"+pair[0];
    if(expected.ContainsKey(key)||actual[key]!=pair[1])throw new Exception("Arena preset not isolated: "+key);
    expected[key]=pair[1];
   }
   foreach(string key in expected.Keys.Cast<string>().Union(actual.Keys.Cast<string>()).Where(k=>k.StartsWith("VICTORY_")))
    if(!String.Equals(expected[key],actual[key],StringComparison.Ordinal))throw new Exception("Unexpected arena preset difference: "+key);
  }
  u.RestoreQuality();
 }
 static void CheckBalanced(Launcher u){
  var quality=u.Setup(line=>{});
  u.RestoreBalanced();
  var balanced=u.Setup(line=>{});
  if(!balanced.IncludeCompute||balanced.AllKnown)throw new Exception("Balanced should inherit Quality preparation scope");
  var changes=new System.Collections.Generic.Dictionary<string,string>{
   {"VICTORY_DLSS_MODE","balanced"},{"VICTORY_NATIVE_1440P","0"},
   {"VICTORY_RENDER_1080P","1"},{"VICTORY_TEXTURE_ROOM_PERCENT","95"},{"VICTORY_HW_RT","0"},{"VICTORY_ACTIVATE_RAYS","0"}
  };
  foreach(var cmd in new[]{"run","shaders","preload","pipeline-status"}){
   var expected=quality.Plan(cmd).EnvironmentVariables;
   var actual=balanced.Plan(cmd).EnvironmentVariables;
   foreach(var change in changes)expected[change.Key]=change.Value;
   expected.Remove("VICTORY_HW_RT_REFIT");expected.Remove("VICTORY_RAYMISS_KEEP");
   foreach(string key in expected.Keys.Cast<string>().Union(actual.Keys.Cast<string>()).Where(k=>k.StartsWith("VICTORY_")))
    if(!String.Equals(expected[key],actual[key],StringComparison.Ordinal))throw new Exception("Balanced differs from Quality in "+cmd+": "+key);
  }
  if(((CheckBox)u.View.FindName("Borderless")).IsChecked!=true)throw new Exception("Balanced should inherit borderless fullscreen");
 }
 static void CheckFirstSparseChoice(string tmp){
  var descriptor=new byte[32];descriptor[28]=17;
  if(!SparseStorage.IsNvmeDescriptor(descriptor,32)||SparseStorage.IsNvmeDescriptor(descriptor,31)||SparseStorage.IsNvmeDescriptor(new byte[32],32))throw new Exception("Wrong NVMe bus classification");
  var dir=Directory.CreateDirectory(Path.Combine(tmp,"sparse-test")).FullName;
  var game=Directory.CreateDirectory(Path.Combine(dir,"game")).FullName;
  File.WriteAllText(Path.Combine(game,"game_scarlett_master.exe"),"");
  var chosen=Path.Combine(dir,"scratch");SparseStorage.Validate(chosen,game);
  var unsafePath=Path.Combine(game,"must-not-be-created");
  bool refused=false;try{SparseStorage.Validate(unsafePath,game);}catch(IOException){refused=true;}
  if(!refused||Directory.Exists(unsafePath))throw new Exception("Sparse storage touched the game folder");
  var profile=Path.Combine(dir,"profile.xml");var fresh=new Launcher(profile);
  ((TextBox)fresh.View.FindName("Game")).Text=game;
  int probes=0;fresh.ConsiderSparseStorage(path=>{probes++;return chosen;});
  if(probes!=1||fresh.Setup(line=>{}).Env["VICTORY_PHYSICAL_PAGES_DIR"]!=Path.Combine(chosen,GameLocation.Key(game)))throw new Exception("First folder did not seed sparse backing");
  var box=(CheckBox)fresh.View.FindName("NvmePages");box.IsChecked=false;box.RaiseEvent(new RoutedEventArgs(System.Windows.Controls.Primitives.ButtonBase.ClickEvent));
  var reopened=new Launcher(profile);reopened.ConsiderSparseStorage(path=>{probes++;return chosen;});
  if(probes!=1||((CheckBox)reopened.View.FindName("NvmePages")).IsChecked==true||reopened.Setup(line=>{}).Env.ContainsKey("VICTORY_PHYSICAL_PAGES_DIR"))throw new Exception("Saved sparse opt-out was not respected");
  var saved=System.Xml.Linq.XElement.Load(profile);
  if((string)saved.Element("nvmeFolder")!=chosen)throw new Exception("Sparse folder override was not saved");
  Console.WriteLine("First-run sparse suggestion, saved opt-out and custom folder validated.");
 }
 static void CheckNvmePages(Launcher u,string tmp){
  var setting=(CheckBox)u.View.FindName("NvmePages");
  setting.IsChecked=false;
  ((TextBox)u.View.FindName("Extra")).Text="VICTORY_FILE_BACKED_PAGES=1\nVICTORY_WINDOWS_FILE_BACKED_PAGES=1";
  var off=u.Setup(line=>{}).Plan("run").EnvironmentVariables;
  if(off["VICTORY_FILE_BACKED_PAGES"]!="0"||off["VICTORY_WINDOWS_FILE_BACKED_PAGES"]!="0")throw new Exception("Sparse backing checkbox must override old settings");
  setting.IsChecked=true;
  ((TextBox)u.View.FindName("Extra")).Text="VICTORY_FILE_BACKED_PAGES=0\nVICTORY_WINDOWS_FILE_BACKED_PAGES=0\nVICTORY_PHYSICAL_PAGES_DIR=unused";
  var e=u.Setup(line=>{});
  var on=e.Plan("run").EnvironmentVariables;
  var path=Path.Combine(Engine.Root,"scratch","physical-pages",GameLocation.Key(tmp));
  if(on["VICTORY_FILE_BACKED_PAGES"]!="1"||on["VICTORY_WINDOWS_FILE_BACKED_PAGES"]!="1"||on["VICTORY_PHYSICAL_PAGES_DIR"]!=path)throw new Exception("Sparse backing settings must reach Play");
  typeof(Launcher).GetMethod("Save",System.Reflection.BindingFlags.Instance|System.Reflection.BindingFlags.NonPublic).Invoke(u,null);
  var reopened=new Launcher(Path.Combine(tmp,"settings.xml"));
  if(((CheckBox)reopened.View.FindName("NvmePages")).IsChecked!=true||reopened.Setup(line=>{}).Env.Of(Plan("run"), "VICTORY_PHYSICAL_PAGES_DIR")!=path)throw new Exception("Sparse backing must survive reopening");
  setting.IsChecked=false;
  ((TextBox)u.View.FindName("Extra")).Text="";
  Console.WriteLine("Sparse NVMe backing verified: toggle, child environment and settings round trip.");
 }
 static T InVisualTree<T>(DependencyObject root) where T : DependencyObject {
  var match=root as T;if(match!=null)return match;
  for(int i=0;i<VisualTreeHelper.GetChildrenCount(root);i++){
   match=InVisualTree<T>(VisualTreeHelper.GetChild(root,i));if(match!=null)return match;
  }
  return null;
 }
 static double Luminance(Color c){
  Func<byte,double> linear=b=>{double v=b/255.0;return v<=0.04045?v/12.92:Math.Pow((v+0.055)/1.055,2.4);};
  return 0.2126*linear(c.R)+0.7152*linear(c.G)+0.0722*linear(c.B);
 }
 static void CheckExpanderHeader(Window window,Expander expander){
  bool wasExpanded=expander.IsExpanded;
  try {
   foreach(bool expanded in new[]{false,true}){
    expander.IsExpanded=expanded;window.UpdateLayout();
    var toggle=(System.Windows.Controls.Primitives.ToggleButton)expander.Template.FindName("head",expander);
    var presenter=(ContentPresenter)toggle.Template.FindName("HeaderText",toggle);
    var text=InVisualTree<TextBlock>(presenter);
    var foreground=text==null?null:text.Foreground as SolidColorBrush;
    var background=(SolidColorBrush)window.FindResource("CardFill");
    if(foreground==null||((Luminance(foreground.Color)+0.05)/(Luminance(background.Color)+0.05))<4.5)
     throw new Exception("Unreadable expander heading: "+expander.Header);
   }
  } finally {expander.IsExpanded=wasExpanded;}
 }
 static void Capture(Window w,string path){
  w.UpdateLayout();var grid=(FrameworkElement)w.Content;
  var bitmap=new RenderTargetBitmap((int)Math.Ceiling(grid.ActualWidth),(int)Math.Ceiling(grid.ActualHeight),96,96,PixelFormats.Pbgra32);bitmap.Render(grid);
  var png=new PngBitmapEncoder();png.Frames.Add(BitmapFrame.Create(bitmap));using(var f=File.Create(path))png.Save(f);
 }
 internal static int Run(){string tmp=Directory.CreateDirectory(Path.Combine(Path.GetTempPath(),Guid.NewGuid().ToString())).FullName;try{RecipeArchive.Test(Path.Combine(tmp,"recipe-archives"));RecipeCarry.Test(Path.Combine(tmp,"recipes"));GameLocation.Test(Path.Combine(tmp,"location-tests"));SharedGameData.Test(Path.Combine(tmp,"shared-save-tests"));CheckScheduling();var payload=Path.Combine(Engine.Root,"runtime");var home=Path.Combine(tmp,"fresh");string first=RuntimeStore.Resolve(home,payload,null),second=RuntimeStore.Resolve(home,Path.Combine(tmp,"moved-package"),null);if(first!=second||first==payload||Engine.Hash(Path.Combine(first,"victory.exe"))!=Engine.Pin)throw new Exception("Fresh-install runtime identity changed on UI move");var u=new Launcher(Path.Combine(tmp,"settings.xml"));var w=u.View;w.ShowInTaskbar=false;w.ShowActivated=false;w.Show();var play=(Button)w.FindName("Launch");if(play.IsEnabled)throw new Exception("Empty path enabled");File.WriteAllText(Path.Combine(tmp,"game_scarlett_master.exe"),"");((TextBox)w.FindName("Game")).Text=tmp;if(!play.IsEnabled)throw new Exception("Folder status incorrect");if(!String.Equals(((Button)w.FindName("NextStep")).Content.ToString(),"Cut down on stutter"))throw new Exception("First-run action should offer preparation without disabling Play");
  var advanced=(Expander)w.FindName("AdvancedPrep");
  CheckExpanderHeader(w,(Expander)w.FindName("PlayTuning"));
  u.Navigate(1,false);CheckExpanderHeader(w,advanced);u.Navigate(0,false);
  Console.WriteLine("Expander text contrast verified in both open and closed states.");
  if(advanced.IsExpanded||!((StackPanel)advanced.Content).Children.Contains((UIElement)w.FindName("QueueDetail"))||!Equals(((Button)w.FindName("Nav1")).Content,"Smoother play")||!Equals(((Button)w.FindName("Pipelines")).Content,"Reduce stutter"))throw new Exception("Player-facing setup and Advanced tools are not separated");
  if(((TextBlock)u.View.FindName("BuildRevision")).Text!=Launcher.BuildRevision()||Launcher.BuildRevision().Length==0)throw new Exception("Missing launcher build revision");
  var migratedPath=Path.Combine(tmp,"retired-experiments.xml");
  File.WriteAllText(migratedPath,"<profile><game>"+System.Security.SecurityElement.Escape(tmp)+"</game><extra>VICTORY_BCPACK_FAST=0\nVICTORY_SWEEP_AHEAD=0\nVICTORY_WATER_TILE_ALLOC=0</extra><settings><setting key=\"VICTORY_SEND_ONEPASS\">0</setting><setting key=\"VICTORY_QUEUE_FAST_DRAIN\">0</setting></settings></profile>");
  var migratedEnv=new Launcher(migratedPath).Setup(line=>{}).Plan("run").EnvironmentVariables;
  if(migratedEnv.Keys.Cast<string>().Any(SettingsPage.IsRetiredExperiment))throw new Exception("A retired experiment setting was imported");
  CheckQuality(u);
  ((TextBox)w.FindName("Extra")).Text="VICTORY_SAMPLED_MARKS=1";
  u.SetOption("VICTORY_DLSS_PRESET","k");
  u.RestoreQuality();CheckQuality(u);
  CheckBalanced(u);
  CheckArenaQuality(u);
  CheckSandBarSwitches(u);
  CheckCnfSwitches(u);
  u.RestoreQuality();
  Console.WriteLine("Quality defaults, Balanced preset, and 96–97% texture shares verified for Play and preparation.");
  if(u.CatalogCount<400)throw new Exception("Runtime settings catalog missing");
  u.SetOption("VICTORY_FRAME_INTERVAL_US","16667");u.SetOption("VICTORY_DSTORAGE_IO","one");u.SetOption("VICTORY_MNK","1");
  foreach(string command in new[]{"run","shaders","preload","pipeline-status"}){
   var plan=u.Setup(line=>{}).Plan(command).EnvironmentVariables;
   if(plan["VICTORY_FRAME_INTERVAL_US"]!="16667"||plan["VICTORY_DSTORAGE_IO"]!="one"||!plan["VICTORY_MNK_BINDINGS"].EndsWith("bindings.ini"))throw new Exception("Typed options did not reach "+command);
  }
  typeof(Launcher).GetMethod("Save",System.Reflection.BindingFlags.Instance|System.Reflection.BindingFlags.NonPublic).Invoke(u,null);
  var again=new Launcher(Path.Combine(tmp,"settings.xml"));if(again.Setup(line=>{}).Env["VICTORY_DSTORAGE_IO"]!="one")throw new Exception("Typed settings did not persist");
  u.SetOption("VICTORY_FRAME_INTERVAL_US",null);u.SetOption("VICTORY_DSTORAGE_IO",null);u.SetOption("VICTORY_MNK",null);
  Console.WriteLine("Guided setup, "+u.CatalogCount+" catalog entries, typed settings and settings round trip verified.");
  CheckSandBarPreset(u);CheckStockProfile(u,tmp);CheckCpuVram(u);CheckExactWave64(u,tmp);CheckNvmePages(u,tmp);CheckFirstSparseChoice(tmp);var prompts=(ComboBox)w.FindName("Prompts");for(int i=0;i<3;i++){prompts.SelectedIndex=i;var opts=u.Setup(line=>{}).Env;if(i==0?opts.ContainsKey("VICTORY_PROMPTS"):opts["VICTORY_PROMPTS"]!=(i==1?"gamepad":"keys"))throw new Exception("Wrong prompt mapping");}prompts.SelectedIndex=1;var histories=Directory.GetDirectories(Path.Combine(tmp,"shared-save-tests","sessions")).Select(v=>Path.Combine(v,"fixture","data")).ToArray();var dlg=SaveHistory.Create(w,histories);dlg.ShowActivated=false;dlg.Show();dlg.Width=380;dlg.Height=310;dlg.UpdateLayout();var ok=(Button)dlg.FindName("Accept");var rows=(ListBox)dlg.FindName("Histories");if(ok.IsEnabled||rows.Items.Count!=2||rows.ActualHeight<=0||ok.TranslatePoint(new Point(0,0),dlg).Y+ok.ActualHeight>dlg.ActualHeight)throw new Exception("Save chooser layout");rows.SelectedIndex=1;if(!ok.IsEnabled||ok.Style!=w.FindResource(typeof(Button)))throw new Exception("Save chooser selection or theme");dlg.Close();var custom=(Expander)w.FindName("Custom");((TextBox)w.FindName("Sources")).Text=tmp;if(u.ShaderSource()!="")throw new Exception("Hidden override selected");custom.IsExpanded=true;if(u.ShaderSource()!=tmp)throw new Exception("Unpacked source ignored");custom.IsExpanded=false;if(!((Button)w.FindName("ReShaders")).IsEnabled)throw new Exception("Clean build requires extra input");foreach(var width in new[]{550,850}){w.Width=width;w.Height=width==550?420:665;for(int i=0;i<4;i++){u.Navigate(i, inspectQueue:false);w.UpdateLayout();var page=(StackPanel)w.FindName("Page"+i);var area=(ScrollViewer)w.FindName("Viewport");if(!page.IsVisible||area.ExtentWidth>area.ViewportWidth+1||play.ActualHeight<24||play.TranslatePoint(new Point(0,0),w).Y+play.ActualHeight>w.ActualHeight)throw new Exception("Layout overflow at "+width+" page "+i);}}
 u.Navigate(0,false);
 var journey=(FrameworkElement)w.FindName("SetupJourney");var tuning=(Expander)w.FindName("PlayTuning");var gameField=(TextBox)w.FindName("Game");
 if(!journey.IsVisible||tuning.IsExpanded)throw new Exception("Setup must take priority over play options");
 var scratchCache=u.Setup(line=>{}).Cache;var shaders=Path.Combine(scratchCache,"shaders");Directory.CreateDirectory(shaders);
 var fixture=Path.Combine(shaders,"launcher-test.fixture");
 string preview=Environment.GetEnvironmentVariable("LAUNCHER_PREVIEW");
 try {
  File.WriteAllText(fixture,"test"); gameField.Text="";gameField.Text=tmp;w.UpdateLayout();
  if(journey.IsVisible||!Equals(((Button)w.FindName("NextStep")).Content,"Play now"))throw new Exception("Returning player should see Play without setup steps");
  if(!String.IsNullOrEmpty(preview))Capture(w,Path.ChangeExtension(preview,"returning.png"));
  File.Delete(fixture);gameField.Text="";gameField.Text=tmp;
  if(!String.IsNullOrEmpty(preview)){
   Capture(w,Path.ChangeExtension(preview,"connected.png"));
   tuning.IsExpanded=true;
   w.UpdateLayout();
   ((ComboBox)w.FindName("RuntimeProfile")).BringIntoView();
   Capture(w,Path.ChangeExtension(preview,"profiles.png"));
   tuning.IsExpanded=false;
   u.Navigate(1,false);
   Capture(w,Path.ChangeExtension(preview,"smoother-play.png"));
   u.Navigate(0,false);
  }
 } finally {if(File.Exists(fixture))File.Delete(fixture);Directory.Delete(scratchCache,true);Directory.Delete(Path.GetDirectoryName(scratchCache));}
 gameField.Text="";
 if(!String.IsNullOrEmpty(preview)){Capture(w,preview);w.Width=550;w.Height=420;Capture(w,Path.ChangeExtension(preview,"narrow.png"));}
 w.Close();var reopened=new Launcher(Path.Combine(tmp,"settings.xml"));if(((CheckBox)reopened.View.FindName("ExactWave64")).IsChecked!=true)throw new Exception("Exact Wave64 option was not saved");if(((CheckBox)reopened.View.FindName("DisableCpuVram")).IsChecked!=true)throw new Exception("CPU VRAM option was not saved");if(((ComboBox)reopened.View.FindName("Prompts")).SelectedIndex!=1)throw new Exception("Prompt preference not saved");var e=new Engine(tmp,tmp,Console.WriteLine);CheckPipelinePlan(e);e.AllKnown=false;if(e.AllKnown||e.Scoped("preload","dir").Length!=2)throw new Exception("Unexpected default scope"); e.AllKnown=true;if(string.Join(" ",e.Scoped("preload","dir"))!="preload dir --all"||string.Join(" ",e.Scoped("pipeline-status"))!="pipeline-status --all")throw new Exception("Scope mismatch"); foreach(var cmd in new[]{"run","shaders","preload","warm","pipeline-status"})if(Env.Of(e.Plan(cmd), "VICTORY_EXPLICIT_PROFILE")!="1")throw new Exception("Explicit profile missing for "+cmd); e.Check("--version");try{e.Pipelines(false);throw new Exception("Empty history accepted");}catch(InvalidOperationException){}Console.WriteLine("All four pages passed narrow and wide layout checks.");return 0;}finally{Directory.Delete(tmp,true);}}
}
